# YQL examples

Small, self-contained YQL programs over the Chinook sample database, ordered from beginner to
advanced. Each file starts with a comment explaining what it shows. Compile one with:

```text
cargo run -- -c examples/01_hello.yql
```

Every example compiles without errors or warnings, and `cargo test --test examples` compiles all
of them and runs the SQL they produce on Chinook (programs that write run on a private copy).

| File | What it shows |
|---|---|
| [01_hello.yql](01_hello.yql) | The smallest program: a database directive, both safety markers, firing with `!` |
| [02_select_where.yql](02_select_where.yql) | Filtering with `.where`, choosing columns with `.select`, `as` names, word operators |
| [03_safety_markers.yql](03_safety_markers.yql) | When `.all_rows()` and `.all_cols()` are needed, and why `.limit` is not a filter |
| [04_literals.yql](04_literals.yql) | Number suffixes, strings, booleans, date/time/datetime, uuid and byte literals |
| [05_casts.yql](05_casts.yql) | Explicit conversions `f64(…)`, `i64(…)`, `Decimal(…)`, `String(…)` |
| [06_strings.yql](06_strings.yql) | `++`, `.len`, `.trim`, `.truncate`, `.contains`, `.starts_with`, `.ends_with`, `.upper` |
| [07_like.yql](07_like.yql) | `.like` patterns with `%`, `_` and escapes |
| [08_nulls.yql](08_nulls.yql) | Nullable columns: `??`, `.is_null()`, `.is_some()` |
| [09_operators.yql](09_operators.yql) | `/`, `//`, `%`, `abs`, `.in([…])`, `.between`, nullable division |
| [10_order_limit.yql](10_order_limit.yql) | `.order_by`, `.desc()`, NULLS LAST, `.offset`/`.limit`, `.distinct()`, `.first()` |
| [11_joins_fk.yql](11_joins_fk.yql) | Joins inferred from foreign keys, `.Table.Col` and lambda column names |
| [12_explicit_joins.yql](12_explicit_joins.yql) | Explicit join conditions, self-joins, `left_join` and nullable join keys |
| [13_group_by.yql](13_group_by.yql) | `.group_by`, aggregates, group filters (HAVING), expression keys |
| [14_whole_table_aggregates.yql](14_whole_table_aggregates.yql) | Aggregates without grouping, `count_nullable` and `inexact_decimal` allowed with reasons |
| [15_alias.yql](15_alias.yql) | `alias` for expressions, queries and tables |
| [16_templates.yql](16_templates.yql) | Unfired fns as templates, `Query<T>` parameters and composition |
| [17_exported_reads.yql](17_exported_reads.yql) | Exported queries (`:one`, `:many`), return types, parameter limits and offsets |
| [18_exported_writes.yql](18_exported_writes.yql) | Exported writes (`:exec`, `:execrows`, `:one`, `:many`) |
| [19_string_params.yql](19_string_params.yql) | `String<N>` parameters, their runtime length check, length arithmetic under `++` |
| [20_if_case.yql](20_if_case.yql) | `if` / `else if` / `else` as CASE expressions |
| [21_match.yql](21_match.yql) | `match` on numbers, strings and booleans |
| [22_dynamic_sort.yql](22_dynamic_sort.yql) | Run-time sort order through `match` / `if` instead of dynamic SQL |
| [23_subquery_in.yql](23_subquery_in.yql) | `.in(query)` and `!x.in(query)` without the NOT IN + NULL trap |
| [24_exists_correlated.yql](24_exists_correlated.yql) | `.exists()` and correlated subqueries through lambda parameters |
| [25_set_operations.yql](25_set_operations.yql) | `.union`, `.union_all`, `.intersect`, `.except` |
| [26_let_cte.yql](26_let_cte.yql) | `let` named queries (CTEs), building on and joining them |
| [27_let_rec.yql](27_let_rec.yql) | `let rec` recursive CTEs: the management chain and a counter |
| [28_inserts.yql](28_inserts.yql) | Inserting records, lists of records and query results, with `.returning` |
| [29_updates_deletes.yql](29_updates_deletes.yql) | Updates using the current row, explicit `.truncate`, deletes with `.returning` |
| [30_upserts.yql](30_upserts.yql) | `.on_conflict(…).update(…)` / `.ignore()`, composite keys, exported upserts |
| [31_transactions.yql](31_transactions.yql) | `tx { }` blocks with several statements |
| [32_lints_thresholds.yql](32_lints_thresholds.yql) | A maintenance script with `#warn rows`, `#deny ratio`, `#deny(lint);` and `#allow(lint, "reason")` |
| [33_app_store_report.yql](33_app_store_report.yql) | App: a sales report from CTEs, joins, grouping and exported functions |
| [34_app_playlist_manager.yql](34_app_playlist_manager.yql) | App: playlist listing, paging, search and editing |
| [35_app_hr_org_chart.yql](35_app_hr_org_chart.yql) | App: an org chart with recursive CTEs over `Employee.ReportsTo` |
| [36_app_invoice_api.yql](36_app_invoice_api.yql) | App: the queries behind an invoice REST API |
| [37_schema_changes.yql](37_schema_changes.yql) | `create table` with keys, references, defaults and an index; `add_column`, `rename_column`, `drop_column` and `add_index` |
| [38_dates.yql](38_dates.yql) | `now()`, `today()`, `.year()` and the other parts, intervals (`days(n)`, `months(n)`, …), `.diff_days`, `Date`/`Time`/`DateTime` conversions |
| [39_window_functions.yql](39_window_functions.yql) | Window functions with `.over(partition_by:, order_by:)`: ranks, `ntile`, `lag`/`lead`, running totals, the top N per group via `let` |
| [40_scalar_subqueries.yql](40_scalar_subqueries.yql) | Queries used as values (one column, at most one row), and joining a query |
| [41_records_and_local_lets.yql](41_records_and_local_lets.yql) | Record types (`type X = { … }`) for `Query<X>` parameters and `-> X?` results; `let` inside fn bodies |
| [42_raw_sql_and_patterns.yql](42_raw_sql_and_patterns.yql) | `raw<T>("… {} …", values)`, `.like()` with computed patterns, `i32()` narrowing, computed `.offset` |
| [43_modules.yql](43_modules.yql) | `use` to import a database, aliases, a `let`, a type and fns from [lib/catalog.yql](lib/catalog.yql) |
| [44_index_friendly_filters.yql](44_index_friendly_filters.yql) | Filters on run-time-checked columns and the `(x ?? 0) == v` idiom that still search an index; `.starts_with` as GLOB |
| [45_pedantic.yql](45_pedantic.yql) | A file that passes `#pedantic;`: named numbers, parenthesized logic, ordered limits, short chains |
| [46_lean_joins_and_lets.yql](46_lean_joins_and_lets.yql) | Joins and `let`s without wasted work: `.join` on NOT NULL foreign keys, `.exists()` instead of a join, `let`s that select what is read |
| [47_loud_guards.yql](47_loud_guards.yql) | `#guards loud;`: invalid stored values always fail the statement, at the cost of index use |
| [48_named_args_and_local_rec.yql](48_named_args_and_local_rec.yql) | Named arguments in fn calls, `let rec` inside a fn, ordering by output columns, value methods on a query |
| [49_triggers.yql](49_triggers.yql) | Triggers (`before` / `after` / `instead of`), `old` and `new`, `fail("…")`, and writing through a view to hide rows instead of deleting them |
| [50_checks_and_enums.yql](50_checks_and_enums.yql) | `@check(...)` constraints and enums: typos and rejected constant writes caught at compile time, arithmetic on bounded columns without overflow checks |
| [51_strict.yql](51_strict.yql) | `#strict;`: pedantic lints on, wrong-result / slow-query / unsafe-write lints as errors, exceptions with reasons |
| [52_cookbook.yql](52_cookbook.yql) | Cookbook recipes: keyset pagination, an enum status column, an audit-log trigger, a recursive walk down a tree, CHECK-bounded arithmetic |
