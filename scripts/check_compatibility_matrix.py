#!/usr/bin/env python3
"""Validate and summarize D01's partial compatibility inventory using Python 3.11+."""
import argparse
from collections import Counter
import json
from pathlib import Path, PurePosixPath
import re
import tomllib
from urllib.parse import urlsplit


class InvalidMatrix(ValueError):
    pass


def require(condition, message):
    if not condition:
        raise InvalidMatrix(message)


def unique_pairs(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"Duplicate JSON key: {key}")
        result[key] = value
    return result


def read_json(path):
    return json.loads(path.read_text(encoding="utf-8"), object_pairs_hook=unique_pairs)


def object_fields(obj, fields, context):
    require(isinstance(obj, dict) and set(obj) == set(fields.split()),
            f"{context}: missing or unexpected fields")


def nonempty(value):
    return isinstance(value, str) and bool(value.strip())


def list_items(value, predicate, context, allow_empty=False):
    require(isinstance(value, list) and (allow_empty or len(value) > 0)
            and all(predicate(item) for item in value), f"{context}: invalid list")


def unique_texts(value, context, allow_empty=False):
    list_items(value, nonempty, context, allow_empty)
    require(len(set(value)) == len(value), f"{context}: duplicated entry")


def registry(value, context):
    list_items(value, lambda item: isinstance(item, dict) and nonempty(item.get("id")), context)
    result = {item["id"]: item for item in value}
    require(len(result) == len(value), f"{context}: duplicate IDs")
    return result


def repo_file(root, value):
    require(nonempty(value), "Empty repository path")
    path = PurePosixPath(value)
    require(not path.is_absolute() and ".." not in path.parts and "\\" not in value
            and ":" not in value, f"Unsafe repository path: {value}")
    resolved = (root / value).resolve()
    require(resolved.is_relative_to(root) and resolved.is_file(), f"Missing repository file: {value}")


def has_rust_test_declaration(source, function):
    """Recognize a literal #[test] declaration with single-line attributes/comments.

    This is a conservative source-shape check, not Rust parsing, compilation,
    cfg evaluation, macro expansion, or authentication of test execution.
    """
    test = r"^[ \t]*#\[[ \t]*test[ \t]*\][ \t]*(?://[^\n]*)?\n"
    intervening = r"(?:[ \t]*(?:#\[[^\n]*\][ \t]*(?://[^\n]*)?|//[^\n]*|)\n)*"
    declaration = r"[ \t]*fn[ \t]+" + re.escape(function) + r"[ \t]*\("
    return re.search(test + intervening + declaration, source.replace("\r\n", "\n"), re.MULTILINE) is not None


def validate(matrix, root):
    root = root.resolve()
    object_fields(matrix, "schema_version matrix_owner_issue baseline_revision inventory_complete targets sources domains rows", "matrix")
    require(type(matrix["schema_version"]) is int and matrix["schema_version"] == 1, "Unknown schema version")
    require(type(matrix["matrix_owner_issue"]) is int and matrix["matrix_owner_issue"] == 181, "Incorrect matrix owner")
    require(isinstance(matrix["baseline_revision"], str) and re.fullmatch(r"[0-9a-f]{40}", matrix["baseline_revision"]), "Invalid baseline revision")
    # This schema deliberately cannot represent a completed/native-verified inventory.
    require(matrix["inventory_complete"] is False, "Schema 1 cannot claim complete inventory")
    sources = registry(matrix["sources"], "sources")
    for src in sources.values():
        object_fields(src, "id kind locator version_scope note", src["id"])
        require(all(nonempty(src[field]) for field in ("locator", "version_scope", "note")), "Empty source")
        require(src["kind"] in ("vendor", "roadmap", "repository"), "Invalid source kind")
        if src["kind"] == "repository":
            repo_file(root, src["locator"])
        else:
            url = urlsplit(src["locator"])
            require(url.scheme == "https" and bool(url.hostname) and not url.username
                    and not url.password, "Invalid source URL")

    targets = registry(matrix["targets"], "targets")
    for target in targets.values():
        object_fields(target, "id product version platform options native_measurement source_ids inventory_complete", target["id"])
        require(all(nonempty(target[field]) for field in ("product", "version", "platform", "options")), "Incomplete target")
        require(target["native_measurement"] == "not_measured" and target["inventory_complete"] is False,
                "Schema 1 only tracks unmeasured reference targets")
        unique_texts(target["source_ids"], "target sources")
        require(set(target["source_ids"]) <= sources.keys(), "Unknown target source")
    require(len({(t["product"], t["version"], t["platform"], t["options"]) for t in targets.values()}) == len(targets),
            "Duplicate target scope")

    domains = registry(matrix["domains"], "domains")
    require(set(domains) == {f"D{i:02}" for i in range(1, 31)}, "D01-D30 domain registry must be present")
    for domain in domains.values():
        object_fields(domain, "id issue name inventory_status remaining", domain["id"])
        require(type(domain["issue"]) is int and domain["issue"] == 180 + int(domain["id"][1:]),
                "Incorrect domain owner")
        require(domain["inventory_status"] == "incomplete" and nonempty(domain["remaining"]) and nonempty(domain["name"]),
                "Schema 1 must record each domain's outstanding inventory")

    fixture_manifest = tomllib.loads((root / "tests/compat/manifest.toml").read_text(encoding="utf-8"))
    fixtures = registry(fixture_manifest["fixtures"], "fixture manifest")
    evidence = registry(read_json(root / "docs/compatibility/result-evidence.json")["evidence"], "result evidence")
    rows = registry(matrix["rows"], "rows")
    mappings = Counter()
    measurements = Counter()
    domains_with_rows = set()
    for row in rows.values():
        rid = row["id"]
        object_fields(row, "id target_id domain issue kind name source_ids implementation test_ids mapping_status reference_measurement version_availability arguments returns limitations", rid)
        require(row["target_id"] in targets and row["domain"] in domains, f"{rid}: unknown scope")
        require(type(row["issue"]) is int and row["issue"] == domains[row["domain"]]["issue"], f"{rid}: incorrect owner")
        require(row["kind"] in ("command", "argument", "return", "gui", "format", "library"), f"{rid}: invalid kind")
        require(nonempty(row["name"]) and nonempty(row["limitations"]), f"{rid}: missing name or limitations")
        unique_texts(row["source_ids"], f"{rid}: sources")
        require(set(row["source_ids"]) <= sources.keys(), f"{rid}: unknown source")
        unique_texts(row["implementation"], f"{rid}: implementation", True)
        for path in row["implementation"]:
            repo_file(root, path)
        unique_texts(row["test_ids"], f"{rid}: tests", True)
        for test_id in row["test_ids"]:
            prefix, sep, key = test_id.partition(":")
            if sep and prefix == "rust":
                path, delimiter, function = key.partition("::")
                require(delimiter and re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", function),
                        f"{rid}: malformed Rust test reference")
                repo_file(root, path)
                require(path.endswith(".rs") and has_rust_test_declaration(
                    (root / path).read_text(encoding="utf-8"), function),
                    f"{rid}: missing Rust test function with literal #[test]: {function}")
            else:
                require(sep and ((prefix == "fixture" and key in fixtures)
                                 or (prefix == "result" and key in evidence)), f"{rid}: unknown test ID {test_id}")
        require(row["mapping_status"] in ("partial", "unclassified", "not_supported"), f"{rid}: invalid mapping status")
        if row["mapping_status"] == "partial":
            require(bool(row["implementation"]), f"{rid}: partial mapping requires implementation")
        require(row["reference_measurement"] == "not_measured", f"{rid}: native measurement not supported in schema 1")
        require(row["version_availability"] in ("unconfirmed", "vendor_announced"), f"{rid}: invalid version availability")
        if row["version_availability"] == "vendor_announced":
            require(any(sources[s]["kind"] == "vendor" and sources[s]["version_scope"] == targets[row["target_id"]]["version"]
                        for s in row["source_ids"]), f"{rid}: missing version-specific vendor source")
        if row["arguments"] is not None:
            unique_texts(row["arguments"], f"{rid}: arguments", True)
        require(row["returns"] is None or nonempty(row["returns"]), f"{rid}: invalid return")
        mappings[row["mapping_status"]] += 1
        measurements[row["reference_measurement"]] += 1
        domains_with_rows.add(row["domain"])
    return {
        "inventory_complete": False,
        "row_count": len(rows),
        "mapping_counts": {k: mappings[k] for k in ("partial", "not_supported", "unclassified")},
        "unclassified_rows": mappings["unclassified"],
        "native_reference_unmeasured_rows": measurements["not_measured"],
        "domains_without_feature_rows": sorted(domains.keys() - domains_with_rows),
        "domains_with_incomplete_inventory": sorted(domains),
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--matrix", type=Path)
    args = parser.parse_args()
    root = Path(__file__).resolve().parents[1]
    try:
        result = validate(read_json(args.matrix or root / "docs/compatibility/matrix.json"), root)
    except (InvalidMatrix, OSError, ValueError, TypeError, KeyError) as exc:
        parser.exit(1, f"Invalid matrix: {exc}\n")
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
