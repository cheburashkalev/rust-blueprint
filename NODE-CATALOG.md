# Как создать ноду Rust Blueprint

[Статический каталог](docs/bp09/catalog.md) · [Матрица операций](docs/bp09/README.md) · [Шаблон для разработчика новой ноды](docs/bp09/node-contribution.md)

Откройте меню правой кнопкой на полотне. Для подбора по типу начните с выходного пина. Каталог общих форм работает и на пустом графе.

В редакторе GPUI меню **+ Node** открывает тот же каталог. В разделе **My Blueprint** доступны функции проекта, макросы и переменные выбранной функции. Найдите **Get ready**, чтобы прочитать локальную переменную `ready`, или **Set ready**, чтобы записать значение в изменяемую переменную. Ноды **Make** собирают структуры и варианты перечислений текущего модуля. У каждого поля свой вход с типом из объявления. Конструкторы поддерживают типы без обобщённых параметров и поля с неизменным составом.

Подключённые библиотеки появляются в разделе **Libraries** после индексации. Переключатель **Workspace → Advanced Rust nodes** добавляет в меню стандартную библиотеку Rust, ноды со свободным вводом кода и раздел **Nightly Rust**.

| Внутренние формы | Действие в IDE |
| --- | --- |
| `Start` | Открыть или создать функцию. Параметры из Details → Inputs появляются выходами Start. |
| `Print`, `Println`, `Branch`, `Sequence`, `Select` | Выбрать действие в Flow Control. Для Sequence число выходов меняется в Details. |
| Коллекции | В Collections доступны Make Vec, Make HashMap, Make HashSet, чтение, добавление, проверка наличия и обход. [Пример](docs/bp09/lookup.png) |
| Варианты | В Option & Result доступны Match Option, Match Result, Value or Default и операции со ссылками. Оператор `?` находится в Operators. |
| `Literal`, `Integer`, `Text`, `Boolean`, `Unit` | Выбрать форму в Literals и указать значение в Details. |
| `Operator`, `Add`, `Less`, `Greater`, `Equal`, `NotEqual`, `LessEqual`, `GreaterEqual` | Выбрать знак в Operators. Старые арифметические и сравнительные ноды представлены соответствующими операторами. Await и ? тоже находятся здесь. |
| `Variant` | В Option & Result выбрать Some, None, Ok или Err. |
| `RustLet`, `RustLetElse`, `VariableSet` | Для создания привязки выбрать let или let … else. Для записи выбрать Set по имени изменяемой переменной или перетащить её из My Blueprint с зажатой Alt. |
| `RustIf`, `RustElseIf`, `RustMatch`, `Loop`, `RustLoop`, `RustAssign` | Найти if, else if, match, While, For, Loop, Rust loop или Assign. Знак присваивания, ветки match, метки циклов и завершающий символ ; настраиваются в Details для соответствующих форм. |
| `RustAction` | В Execution доступны Evaluate, Result, Return, break и continue. Return функции создаётся также через Details → Outputs. Объявления, комментарии, пустые блоки и элементы Rust находятся в Rust. Для присваиваний из старых графов используйте Assign. |
| `RustSyntax` | Разделы Collections, Values, Expressions и Macros содержат шаблоны операций. Get доступен также из My Blueprint. Для нестабильных выражений try и yield есть раздел Nightly Rust. Нестандартные токены макроса сохраняются при импорте; для ручного ввода произвольного выражения доступен Rust expression. |
| `RustInvoke`, `RustCall`, `RustCallExec`, `RustFunctionResult` | Найти имя функции или метода и выбрать Exec либо Value. Режим можно поменять на полотне. Для собственного пути использовать Function call result и его список аргументов, для макроса — Macro statement. У async-функции выход содержит Future, к нему подключается Await. |
| `RustExpr`, `RustBlock`, `RustStatement` | Включить Advanced Rust nodes и выбрать Rust expression, Rust block или Rust statement. |
| `JsonOp` | Открыть категорию JSON и выбрать действие с объектом, массивом, значением или текстом. |
| `HttpAction` | В проекте HTTP API на полотне main доступны Create server, Add route и Start server. В Details регистрации выбираются метод и функция, на ноде запуска задаётся адрес. Двойной щелчок по маршруту открывает обработчик. |
| `HttpAction` в обработчике | Read JSON разбирает тело запроса по полям, Make JSON собирает объект, Return HTTP response задаёт формат и статус. Для полей доступны Text, Integer, Number (f64), Boolean, Object, Array и JSON. Новая функция создаётся через My Blueprint → + Add → HTTP handler. |
| `HttpRouter`, `HttpRegister`, `HttpRoute`, `HttpBind`, `HttpServe`, `HttpResponse`, `HttpJsonObject`, `HttpJsonRead` | Эти ноды поддерживаются встроенным компилятором старых графов. В автономном графе доступны в группе HTTP API. При открытии старого серверного .blueprint IDE создаёт Cargo-проект с отдельными полотнами обработчиков. |

### Работа с JSON на полотне

Откройте меню правой кнопкой на полотне и раскройте **JSON**. В **Serialization** есть Decode JSON для разбора текста и Encode JSON для компактной или форматированной записи. В **Objects** находятся операции чтения, записи, удаления и объединения полей. **Arrays** содержит операции создания, добавления, чтения по индексу и получения длины. В **Values** можно посмотреть тип, проверить null и преобразовать значение.

Например, чтобы прочитать цену из тела запроса, соедините **Start → body** с **Decode JSON → Text**. Выход **JSON** подключите к **Get Number Field → Object** и укажите `price` в **Details → Field name**. Выход **Number** содержит число, а **Success** можно подключить к **Branch**. Для динамического имени подайте строку на пин **Field name**.

**Decode JSON** возвращает **Success = false** при ошибке синтаксиса. Корректный текст `null` даёт **Success = true**. У **Get Field** существующее поле со значением `null` также считается найденным. Операции Set Field, Remove Field, Append Array Item и Merge Objects возвращают обновлённую копию на выходе **JSON**. У Merge Objects пин **Overwrite** определяет, заменять ли одноимённые поля. По умолчанию замена включена.
