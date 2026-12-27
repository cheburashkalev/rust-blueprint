# Статические ноды каталога Rust Blueprint

[Матрица операций](README.md) · Число портов указано для новой ноды до изменения параметров. Включены расширенные ноды Rust.

Всего позиций — 165.

| Группа | Нода | Входы | Выходы |
| --- | --- | ---: | ---: |
| JSON::Objects | New JSON Object | 0 | 1 |
| JSON::Objects | Get Field Names | 1 | 2 |
| JSON::Objects | Has Field | 2 | 1 |
| JSON::Objects | Get Field | 2 | 2 |
| JSON::Objects | Get String Field | 2 | 2 |
| JSON::Objects | Get Integer Field | 2 | 2 |
| JSON::Objects | Get Number Field | 2 | 2 |
| JSON::Objects | Get Boolean Field | 2 | 2 |
| JSON::Objects | Get Array Field | 2 | 2 |
| JSON::Objects | Get Object Field | 2 | 2 |
| JSON::Objects | Set Field | 3 | 2 |
| JSON::Objects | Remove Field | 2 | 2 |
| JSON::Objects | Merge Objects | 3 | 2 |
| JSON::Arrays | New JSON Array | 0 | 1 |
| JSON::Arrays | Append Array Item | 2 | 2 |
| JSON::Arrays | Get Array Item | 2 | 2 |
| JSON::Arrays | Array Length | 1 | 2 |
| JSON::Values | To JSON Value | 1 | 1 |
| JSON::Values | JSON Null | 0 | 1 |
| JSON::Values | Is JSON Null | 1 | 1 |
| JSON::Values | JSON Value Type | 1 | 1 |
| JSON::Values | As String | 1 | 2 |
| JSON::Values | As Integer | 1 | 2 |
| JSON::Values | As Number | 1 | 2 |
| JSON::Values | As Boolean | 1 | 2 |
| JSON::Values | As Array | 1 | 2 |
| JSON::Values | As Object | 1 | 2 |
| JSON::Serialization | Decode JSON | 1 | 2 |
| JSON::Serialization | Encode JSON | 1 | 1 |
| JSON::Serialization | Encode JSON (pretty) | 1 | 1 |
| EXECUTION | Print | 2 | 1 |
| EXECUTION | println! | 1 | 1 |
| EXECUTION | Branch | 2 | 3 |
| EXECUTION | Sequence | 1 | 2 |
| EXECUTION | Select | 3 | 1 |
| EXECUTION | Evaluate | 2 | 1 |
| EXECUTION | Result | 2 | 1 |
| EXECUTION | Return | 2 | 1 |
| EXECUTION | break | 2 | 0 |
| EXECUTION | continue | 1 | 1 |
| LITERALS | Literal | 0 | 1 |
| LITERALS | Integer | 0 | 1 |
| LITERALS | Text | 0 | 1 |
| LITERALS | Boolean | 0 | 1 |
| LITERALS | Unit · () | 0 | 1 |
| OPERATORS | + Add | 2 | 1 |
| OPERATORS | - Subtract | 2 | 1 |
| OPERATORS | * Multiply | 2 | 1 |
| OPERATORS | / Divide | 2 | 1 |
| OPERATORS | % Remainder | 2 | 1 |
| OPERATORS | == Equal | 2 | 1 |
| OPERATORS | != Not equal | 2 | 1 |
| OPERATORS | < Less than | 2 | 1 |
| OPERATORS | > Greater than | 2 | 1 |
| OPERATORS | <= Less or equal | 2 | 1 |
| OPERATORS | >= Greater or equal | 2 | 1 |
| OPERATORS | && Logical AND | 2 | 1 |
| OPERATORS | &#124;&#124; Logical OR | 2 | 1 |
| OPERATORS | ! NOT / complement | 1 | 1 |
| OPERATORS | & Bitwise AND | 2 | 1 |
| OPERATORS | &#124; Bitwise OR | 2 | 1 |
| OPERATORS | ^ Bitwise XOR | 2 | 1 |
| OPERATORS | << Shift left | 2 | 1 |
| OPERATORS | >> Shift right | 2 | 1 |
| OPERATORS | - Negate | 1 | 1 |
| OPERATORS | * Dereference | 1 | 1 |
| OPERATORS | Await · .await | 1 | 1 |
| OPERATORS | Propagate error · ? | 1 | 1 |
| OPTION & RESULT | Some | 1 | 1 |
| OPTION & RESULT | None | 0 | 1 |
| OPTION & RESULT | Ok | 1 | 1 |
| OPTION & RESULT | Err | 1 | 1 |
| RUST | Rust expression | 1 | 1 |
| RUST | Rust block | 2 | 1 |
| RUST | let | 2 | 1 |
| RUST | let … else | 2 | 2 |
| RUST | let declaration | 1 | 1 |
| RUST | Comment | 1 | 1 |
| RUST | Rust item | 1 | 1 |
| RUST | Empty block | 1 | 1 |
| RUST | Rust statement | 1 | 1 |
| RUST | if | 2 | 3 |
| RUST | else if | 2 | 2 |
| RUST | match | 2 | 3 |
| RUST | Rust loop | 1 | 2 |
| RUST | = Assign | 3 | 1 |
| RUST | While | 2 | 2 |
| RUST | For | 2 | 3 |
| RUST | Loop | 1 | 2 |
| HTTP API | Create server | 1 | 2 |
| HTTP API | Add route | 2 | 2 |
| HTTP API | Start server | 2 | 0 |
| HTTP API | Read JSON | 2 | 1 |
| HTTP API | Make JSON | 0 | 1 |
| HTTP API | Return HTTP response | 2 | 0 |
| Text | Empty String | 0 | 1 |
| Collections | Make Vec | 2 | 1 |
| Collections | Make HashMap | 2 | 1 |
| Collections | Make HashSet | 2 | 1 |
| Collections | Vec · Push | 3 | 1 |
| Collections | Vec · Get | 2 | 1 |
| Collections | HashMap · Insert | 4 | 1 |
| Collections | HashMap · Get | 2 | 1 |
| Collections | HashSet · Insert | 3 | 1 |
| Collections | HashSet · Contains | 2 | 1 |
| Collections | Length | 1 | 1 |
| Collections | Is Empty | 1 | 1 |
| Collections | Iterate by Reference | 1 | 1 |
| Collections | Iterate by Value | 1 | 1 |
| Option & Result | Option · Copied | 1 | 1 |
| Option & Result | Option · Cloned | 1 | 1 |
| Option & Result | Option · As Ref | 1 | 1 |
| Option & Result | Result · As Ref | 1 | 1 |
| Option & Result | Option · Value or Default | 2 | 1 |
| Option & Result | Result · Value or Default | 2 | 1 |
| Collections | Tuple | 2 | 1 |
| Collections | Make Array | 2 | 1 |
| Collections | Repeat array | 2 | 1 |
| Collections | Index | 2 | 1 |
| Collections | Get Element | 2 | 1 |
| Collections | Range | 2 | 1 |
| Collections | Inclusive range | 2 | 1 |
| Collections | Range from | 1 | 1 |
| Collections | Range to | 1 | 1 |
| Collections | Inclusive range to | 1 | 1 |
| Collections | Full range | 0 | 1 |
| Values | Rust path | 0 | 1 |
| Values | Variable | 0 | 1 |
| Values | Field | 1 | 1 |
| Values | Build struct | 2 | 1 |
| Values | Borrow | 1 | 1 |
| Values | Borrow mutable | 1 | 1 |
| Values | Raw const pointer | 1 | 1 |
| Values | Raw mutable pointer | 1 | 1 |
| Values | Cast | 1 | 1 |
| Values | Group | 1 | 1 |
| Expressions | If value | 3 | 1 |
| Expressions | Match value | 3 | 1 |
| Expressions | Match pattern | 1 | 1 |
| Expressions | Closure | 1 | 1 |
| Expressions | Block value | 1 | 1 |
| Expressions | Async block | 1 | 1 |
| Expressions | Async move block | 1 | 1 |
| Expressions | Move closure | 1 | 1 |
| Expressions | Placeholder | 0 | 1 |
| Nightly Rust | Try block | 1 | 1 |
| Nightly Rust | Yield | 1 | 1 |
| Expressions | Const block | 1 | 1 |
| Expressions | Unsafe block | 1 | 1 |
| Expressions | Assignment value | 2 | 1 |
| Expressions | Return value | 1 | 1 |
| Expressions | Break value | 1 | 1 |
| Expressions | Continue value | 0 | 1 |
| Expressions | Loop value | 1 | 1 |
| Expressions | While value | 2 | 1 |
| Expressions | For value | 2 | 1 |
| Macros | format! | 2 | 1 |
| Macros | vec! | 2 | 1 |
| Macros | Macro call | 1 | 1 |
| Calls | Function call result | 1 | 1 |
| Calls | Method result | 2 | 1 |
| Calls | Call callable | 2 | 1 |
| Macros | Macro statement | 2 | 1 |
| Option & Result | Match Option | 2 | 4 |
| Option & Result | Match Result | 2 | 5 |
