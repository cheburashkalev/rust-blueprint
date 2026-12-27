# BP06 · Меню действий Rust

В [контрольном сценарии](../../src/gpui_editor/action_acceptance.rs) ожидаемое действие вошло в первую пятёрку **30 раз из 30** при пороге 27. Выборка фиксированная. Она охватывает встроенные действия и функции тестового модуля. Реальные проекты с другими библиотеками могут дать другую выдачу.

![Поиск integer в нативном окне GPUI](palette.png)

## Контрольные запросы

Результаты получены из журнала оконного теста при пустых избранном и истории. В таблице указан порядок действий до пятой позиции включительно.

| Запрос | Цель | Первые результаты |
|---|---|---|
| integer | Integer | Integer, As Integer, Get Integer Field |
| строка | Text | Text |
| флаг | Boolean | Boolean |
| условие | Branch | Branch |
| print | Print | Print, println! |
| форматирование | println! | println! |
| сумма | + Add | + Add |
| вычесть | - Subtract | - Subtract |
| произведение | * Multiply | * Multiply |
| деление | / Divide | / Divide |
| остаток | % Remainder | % Remainder |
| == | == Equal | == Equal |
| меньше | < Less than | < Less than, <= Less or equal, >= Greater or equal |
| logical or | \|\| Logical OR | \|\| Logical OR, && Logical AND |
| перебор | For | For |
| цикл пока | While | While |
| вернуть | Return | Return |
| result ошибка | Err | Err |
| option значение | Some | Some |
| массив | Array | Array, New JSON Array |
| кортеж | Tuple | Tuple, Unit · () |
| range | Range | Range, Range from, Range to, Full range, Inclusive range |
| parse json | Decode JSON | Decode JSON |
| serialize json | Encode JSON | Encode JSON, Decode JSON |
| имена полей | Get Field Names | Get Field Names |
| индекс | Index | Index |
| compute_total | compute_total | compute_total |
| billing total | compute_total | compute_total |
| order_count | order_count | order_count |
| lookup_order | lookup_order | lookup_order |

## Проверка соединений

Для каждого разрешённого действия тест создаёт его ноду в отдельной копии графа и передаёт предложенную пару пинов в Graph::connect. Все **466 соединений** приняты валидатором. Проверялись пять выходов и два входа.

| Начало жеста | Проверено |
|---|---:|
| Выход общей ссылки на Order | 82 |
| Выход изменяемой ссылки на Order | 86 |
| Выход ссылки на Bag с параметром i64 | 80 |
| Числовой выход i64 | 82 |
| Выход выполнения | 38 |
| Вход Option с параметром i64 | 62 |
| Вход выполнения | 36 |

Проверки включают приватную функцию соседнего модуля, два специализированных impl, методы с общей и изменяемой ссылкой, явное время жизни и несовместимый результат Option со строкой. Когда фильтр выключен, попытка подтвердить недоступный метод сохраняет исходный граф. Сложные ограничения трейтов и ещё не выведенные типы требуют отдельной проверки компилятором Rust.

## Сохранение выбора и настроек

Избранное и 12 последних разных действий сохраняются в настройках IDE. Проверка читает записанный временный файл настроек и сверяет ключи. В тесте фонового поиска к каталогу добавляются 600 функций. Из трёх быстрых запросов применяется последний. При расширении запроса сохраняется выбранная функция. Изменение версии документа или переход к другой функции отбрасывает устаревший результат.

[Подготовка описаний и ранжирование](../../src/gpui_editor/action_search.rs) · [Фоновый поиск](../../src/gpui_editor/action_jobs.rs) · [Проверки контекста и интерфейс](../../src/gpui_editor/action_menu.rs)

## Повторный запуск

В PowerShell из корня проекта на Windows с графическим сеансом выполните следующие команды.

```powershell
cargo test --locked --workspace action_menu -- --test-threads=1
cargo test --locked -p blueprint-editor --lib bp06_palette_acceptance -- --ignored --nocapture
$env:BP06_PREVIEW = '1'
cargo test --locked -p blueprint-editor --lib focused_search_and_enter -- --ignored
Remove-Item Env:BP06_PREVIEW
```
