# Перенос и восстановление проекта

## Перенос на другой компьютер или каталог

1. Закройте IDE и скопируйте весь каталог Cargo-проекта, включая `Cargo.toml`, `Cargo.lock`, Rust-файлы и скрытые `src/.rust-blueprint` каталоги. Там хранится вид графов, а в `Cargo.toml` — зависимости проекта.
2. Установите Rust/Cargo и компоненты для сборки GPUI на новой машине. Установите `rust-analyzer` командой `rustup component add rust-analyzer`, если нужны переходы по коду, references, переименование и Extract Function.
3. Запустите IDE, нажмите **Ctrl+O**, выберите `Cargo.toml` и дождитесь Cargo/rust-analyzer. Запустите **Ctrl+Shift+B**.
4. Если исходник открывается, а анализатор недоступен, сначала проверьте `rust-analyzer --version` в той же среде запуска и переменную PATH. Базовое редактирование исходника остаётся доступно; семантические команды покажут ошибку установки.

При переносе между ОС также проверьте внешние инструменты и системные библиотеки, используемые зависимостями. IDE не копирует toolchain, Cargo registry, переменные окружения или секреты. Настройки Cargo-конфигураций хранятся локально у пользователя и не содержат значений окружения.

## Не-ASCII пути

Файлы Rust и каталоги проекта могут содержать Unicode-символы. В тестах сохранение/восстановление использует `пример.rs`; избегайте ручной переименовки только JSON-файла без его исходника. Если Cargo или сторонняя зависимость не поддерживает конкретный путь, проверьте это запуском Cargo из терминала.

## Зависимость не скачалась или недоступна

- Проверьте точную команду Cargo и полный вывод в **Console** или **Problems**.
- Выполните ту же команду `cargo check` или `cargo test` в терминале из каталога проекта. Runner IDE запускает Cargo, а не подменяет его разрешение зависимостей.
- Проверьте имя/версию в `Cargo.toml`, Cargo registry, сеть, proxy и Cargo config. Для офлайн-среды используйте уже загруженную зависимость или восстановите доступ до Cargo registry.
- Не удаляйте `Cargo.lock` и исходники как способ сбросить ошибку. Повторите проверку после устранения причины.

## Повреждённый JSON раскладки или прерванная запись

1. Закройте IDE и скопируйте весь проект, включая `.json.pending`.
2. Повторно откройте Rust-файл. Если редактор сообщает о повреждённом или более новом JSON, он должен перейти в режим только для чтения и оставить исходные байты на месте.
3. Сначала сохраните исходник и копию JSON. Для временного возвращения к графу можно переместить копию повреждённого sidecar в отдельный каталог, чтобы IDE импортировала граф из Rust. Оригинал не удаляйте.
4. При `.json.pending` не удаляйте журнал до копирования: он может содержать версии исходника до и после незавершённой транзакции.

## Конфликт с внешним редактором

Не сохраняйте поверх неизвестной версии. В IDE откройте **Compare** и сравните исходники; **Save copy…** создаёт отдельный каталог с локальным Rust и графом; **Reload…** заменяет локальное состояние версией с диска после подтверждения. Если нужны обе версии, сначала выберите **Save copy…**.

## Автоматические проверки

```powershell
cargo test --locked -p blueprint-infrastructure --lib recovery_bp183_project_sidecars_open_after_relocation_to_unicode_path
cargo test --locked -p blueprint-infrastructure --lib interrupted_save_reopens_a_consistent_pair_at_each_boundary
cargo test --locked -p blueprint-infrastructure --lib recovery_preserves_external_changes_and_damaged_journals
cargo test --locked -p blueprint-infrastructure --lib newer_format_is_readable_from_rust_and_all_document_writes_are_rejected
cargo test --locked -p blueprint-infrastructure --lib compare_and_copy_preserve_the_original_and_all_saved_functions
cargo test --locked -p blueprint-infrastructure --lib missing_analyzer_reports_how_to_install_it
cargo test --locked -p blueprint-infrastructure --lib cargo_test_job_reports_command_and_classifies_real_results
```

Проверки тестируют Unicode-путь и перенос проекта вместе с sidecar, сбой транзакции на каждом этапе записи, внешний файл, усечённый журнал, повреждённый граф, неизвестную версию схемы, сохранение сравнения и копии, подсказку установки отсутствующего rust-analyzer и ошибку Cargo при недоступной зависимости. Все семь команд выше повторно прошли 13 декабря 2026 года на Windows x64, Rust 1.100.0. Это подтверждает автоматические сценарии на текущей машине, но не заменяет физический перенос проекта на отдельный компьютер.
