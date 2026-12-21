# Рекурсия, макросы, async и обрыв DAP

BP16.4 проверен на Cargo-проектах Rust.

## Рекурсия, вызовы и макросы

Интеграционный тест с установленным CodeLLDB запускает Rust fixture с двумя вызовами `calculate`, рекурсией `recurse(2)` и макросом `plus_one!`. Он останавливается на втором вызове функции, проходит внутрь `calculate`, пошагово углубляется до трёх рекурсивных кадров, выполняет макрос и проверяет результат `expanded = 3`. CodeLLDB привязывает breakpoint на строке вызова макроса к следующей исполняемой строке Rust; тест проверяет фактически разрешённую строку и локальное значение.

## Async события и фильтры Trace

Трассировочный runtime выдаёт `AwaitResume`, когда верхний инструментированный future переходит из `Pending` к следующему poll. Вложенные future одного task не дублируют запись. Событие сохраняет активные `call_id` и `task_id`, поэтому Trace может отфильтровать ленту и Watch по вызову или задаче, а также оставить только возобновления await. Gap-события остаются видимыми при фильтрации. Подсветка пройденных связей учитывает выбранную задачу, но не скрывается при включённом фильтре типа события.

Интеграционный async-тест покрывает `YieldOnce`, повторный poll, последовательные await и параллельные задачи. Отдельный CodeLLDB DAP-сценарий останавливает async-граф после `Pending`/resume и проверяет совпадение call/task ID в runtime-событии и отладочном snapshot. Trace UI фильтрует события по runtime call/task выбранного DAP-потока; обычный Trace-фильтр также проверяет сочетание call/task ID, фильтр await и сохранение Gap.

## Потеря DAP-канала

Runner читает PID из DAP `process` event, если адаптер его присылает. При закрытии канала он завершает дерево debuggee; если PID debuggee не сообщён, завершает дерево самого адаптера. На Windows используется `taskkill /T /F`. На Unix DAP-адаптер запускается в отдельной process group, которую runner может завершить целиком. Если ОС не подтвердила завершение дерева процессов, задача завершается ошибкой вместо ложного сообщения об успешном завершении.

Интеграционный тест закрывает DAP receive channel, пока fixture стоит на breakpoint, и проверяет, что процесс fixture исчезает. Это отдельно от штатной команды Stop.

## Проверки

Windows CodeLLDB integration test:

```powershell
$env:RUST_BLUEPRINT_TEST_DAP_ADAPTER = 'C:\Users\duxan\.vscode\extensions\vadimcn.vscode-lldb-1.12.1\adapter\codelldb.exe'
cargo build --locked --bin rust-blueprint --features gpui-ui
$env:RUST_BLUEPRINT_TRACE_WRAPPER_EXECUTABLE = "$pwd\target\debug\rust-blueprint.exe"
cargo test --locked --bin rust-blueprint --features gpui-ui project::runner::trace_tests::dap_ -- --nocapture
```

Async trace и UI фильтры:

```powershell
cargo test --locked --bin rust-blueprint --features gpui-ui project::runner::trace_tests::traced_async_runs_keep_task_identity_across_await_and_pending -- --nocapture
cargo test --locked --bin rust-blueprint --features gpui-ui gpui_editor::trace_view::tests::task_and_await_filters_preserve_gaps_and_match_both_ids -- --nocapture
```
