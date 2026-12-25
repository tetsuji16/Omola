import copy
from pathlib import Path
import unittest

from check_compatibility_matrix import InvalidMatrix, has_rust_test_declaration, read_json, validate, unique_pairs


ROOT = Path(__file__).resolve().parents[1]
MATRIX = read_json(ROOT / "docs/compatibility/matrix.json")


class MatrixTests(unittest.TestCase):
    def setUp(self):
        self.matrix = copy.deepcopy(MATRIX)

    def rejects(self, message):
        with self.assertRaisesRegex(InvalidMatrix, message):
            validate(self.matrix, ROOT)

    def test_real_inventory_and_counts(self):
        result = validate(self.matrix, ROOT)
        self.assertFalse(result["inventory_complete"])
        self.assertEqual(result["unclassified_rows"], sum(r["mapping_status"] == "unclassified" for r in self.matrix["rows"]))
        self.assertEqual(result["native_reference_unmeasured_rows"], len(self.matrix["rows"]))
        self.assertEqual(result["domains_with_incomplete_inventory"], [f"D{i:02}" for i in range(1, 31)])
        self.assertEqual(result, validate(copy.deepcopy(self.matrix), ROOT))

    def test_duplicate_key_rejected(self):
        with self.assertRaisesRegex(InvalidMatrix, "Duplicate JSON key"):
            unique_pairs([("schema_version", 1), ("schema_version", 2)])

    def test_duplicate_row_rejected(self):
        self.matrix["rows"].append(self.matrix["rows"][0])
        self.rejects("duplicate IDs")

    def test_domain_omission_rejected(self):
        self.matrix["domains"].pop()
        self.rejects("domain registry")

    def test_false_native_claim_rejected(self):
        self.matrix["rows"][0]["reference_measurement"] = "verified"
        self.rejects("native measurement")

    def test_false_completion_rejected(self):
        self.matrix["inventory_complete"] = True
        self.rejects("complete inventory")

    def test_wrong_issue_rejected(self):
        self.matrix["rows"][0]["issue"] = 210
        self.rejects("incorrect owner")

    def test_unknown_test_rejected(self):
        self.matrix["rows"][0]["test_ids"] = ["fixture:nonexistent"]
        self.rejects("unknown test ID")

    def test_missing_rust_test_function_rejected(self):
        self.matrix["rows"][0]["test_ids"] = [
            "rust:crates/omola-cli/tests/dependent_translation.rs::nonexistent_test"
        ]
        self.rejects("missing Rust test function")

    def test_existing_plain_helper_rejected(self):
        self.matrix["rows"][0]["test_ids"] = [
            "rust:crates/omola-cli/tests/dependent_translation.rs::fixture"
        ]
        self.rejects("missing Rust test function")

    def test_literal_rust_test_attribute_with_ignore_and_comment(self):
        source = (
            '#[test]\r\n'
            '#[ignore = "requires real OMC"]\r\n'
            '// Explanation.\r\n'
            '#[cfg(unix)]\r\n'
            '\r\n'
            'fn real_test() {}\r\n'
        )
        self.assertTrue(has_rust_test_declaration(source, "real_test"))
        self.assertFalse(has_rust_test_declaration(source, "helper"))
        self.assertFalse(has_rust_test_declaration(
            "#[test]\nfn actual() {}\nfn helper() {}", "helper"))
        self.assertFalse(has_rust_test_declaration(
            "// #[test]\nfn helper() {}", "helper"))
        self.assertFalse(has_rust_test_declaration(
            "#[test]\nasync fn unsupported() {}", "unsupported"))

    def test_invalid_path_rejected(self):
        self.matrix["rows"][0]["implementation"] = ["../outside.rs"]
        self.rejects("Unsafe repository path")

    def test_missing_path_rejected(self):
        self.matrix["rows"][0]["implementation"] = ["crates/missing.rs"]
        self.rejects("Missing repository file")

    def test_version_claim_no_exact_source_rejected(self):
        row = next(row for row in self.matrix["rows"] if row["version_availability"] == "vendor_announced")
        row["source_ids"] = ["ds-os", "roadmap"]
        self.rejects("version-specific vendor source")

    def test_unclassified_not_hidden(self):
        row = next(row for row in self.matrix["rows"] if row["mapping_status"] == "unclassified")
        previous = validate(self.matrix, ROOT)["unclassified_rows"]
        row["mapping_status"] = "not_supported"
        new = validate(self.matrix, ROOT)
        self.assertEqual(new["unclassified_rows"], previous - 1)
        self.assertFalse(new["inventory_complete"])

    def test_unknown_source_rejected(self):
        self.matrix["rows"][0]["source_ids"] = ["missing"]
        self.rejects("unknown source")

    def test_partial_without_implementation_rejected(self):
        row = next(row for row in self.matrix["rows"] if row["mapping_status"] == "partial")
        row["implementation"] = []
        self.rejects("requires implementation")


if __name__ == "__main__":
    unittest.main()
