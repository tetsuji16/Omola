# D01 compatibility inventory (partial)

[Issue #181](https://github.com/tetsuji16/Omola/issues/181) owns
`matrix.json`. This initial inventory is based on the existing Omola
bridge/format documentation and the official version-specific vendor
announcement for Windows Dymola Standalone 2026x Refresh 1. It is deliberately
**not complete**. Other versions, Linux, optional products, exact build and
compiler, and installed license options must be inventoried separately;
the 2026x base-release licensing document is not proof of Refresh 1 support.
No licensed native Dymola runtime or authorized cross-tool files were tested.

Run from the repository root using Python 3.11 or newer (standard library only):

```sh
python3 scripts/check_compatibility_matrix.py
python3 -m unittest discover -s scripts -p test_compatibility_matrix.py
```

The version-1 data shape is documented by `matrix.schema.json`. The executable
validator also checks unique IDs, explicit D01–D30 ownership, repository paths,
source references and existing test identifiers. It emits derived counts;
do not manually set totals or count missing rows as supported. In particular,
`unclassified_rows` counts known rows not yet mapped, **not unknown features**.
`domains_without_feature_rows` identifies entirely uncatalogued roadmap domains;
all 30 domains still have incomplete feature inventories. A zero count of
unclassified known rows would not establish completeness.

- **Mapping:** partial (some Omola implementation), not_supported (named route
  absent), unclassified (investigation outstanding). A partial mapping is neither
  a compatibility score nor an observed reference match.
- **Reference measurement:** not_measured for every row. Schema 1 deliberately
  cannot mark native parity or inventory completion; a later schema must
  represent exact native reference measurements and verified scope.
- **Version availability:** vendor_announced only for exact-version vendor
  evidence; unconfirmed otherwise. Public highlights are not exhaustive
  API/GUI lists. Null arguments/returns mean not inventoried, not no arguments.
- **Test IDs:** `fixture:<id>` refers to the current compatibility manifest,
  and is a prospective reproducible test route, not a recorded pass.
  `rust:<repository path>::<function>` identifies an existing Rust test
  source function; the verifier checks the file and literal `#[test]` declaration
  shape (including single-line attributes and comments), not Rust parsing,
  macro expansion, conditional compilation or execution. Other test declaration
  styles need explicit support rather than accepting a bare helper function.
  `result:<id>` refers to historical observations and their exact scope,
  revision and limitations in `result-evidence.json`. That file remains the
  D10/D11 evidence source and is not duplicated here. Empty lists are visible
  gaps, not implicitly passing tests.

The existing release gate and OMEdit verifier retain their separate scopes.
Adding/validating this matrix does not change release thresholds, native
reference requirements, or issue closure. Extend the catalog with exact API
signatures/returns, contextual GUI routes, format/library/option inventories,
and independently reproducible reference comparisons under their owner
issues. Only after that work may #181 claim completion.
