use super::*;
use crate::gpui_editor::Settings;

#[derive(Clone, Default)]
pub(super) struct Info {
    pub key: String,
    pub hint: String,
    pub blocked: Option<String>,
    pub favorite: bool,
    pub recent: Option<usize>,
    pub proximity: u8,
    pub unresolved: bool,
}

fn aliases(title: &str) -> &'static str {
    match title {
        "Make Vec" | "vec!" => "vector list вектор список создать",
        "Make HashMap" => "map dictionary словарь карта создать",
        "Make HashSet" => "set unique множество создать",
        "Vec · Push" | "HashMap · Insert" | "HashSet · Insert" => "add добавить вставить",
        "Vec · Get" => "safe index option безопасный индекс получить",
        "HashMap · Get" => "lookup option ключ словарь найти получить",
        "HashSet · Contains" => "membership множество содержит проверить",
        "Iterate by Reference" => {
            "iter .iter() slice::iter borrow foreach цикл обход ссылка заимствование"
        }
        "Iterate by Value" => "into_iter move foreach цикл обход значение потребление",
        "Length" => "len размер длина",
        "Is Empty" => "is_empty пустой пусто",
        "Match Option" => "some none разобрать вариант наличие",
        "Match Result" => "ok err разобрать результат ошибка",
        "Option · Value or Default" | "Result · Value or Default" => {
            "unwrap_or_else fallback lazy значение умолчанию замена"
        }
        "Option · Copied" | "Option · Cloned" => "copy clone копия клонировать",
        "Option · As Ref" | "Result · As Ref" => "as_ref ссылка заимствовать",
        "Sequence" => "then order steps порядок последовательность шаги",
        "Select" => "if else lazy choice выбор выбрать условный",
        "Branch" => "if condition split условие ветвление развилка если",
        "Print" => "output log console вывод печать консоль",
        "println!" => "print console format вывести печать форматирование",
        "Integer" => "int i64 integer число целое",
        "Text" => "str string строка текст",
        "Empty String" => "string::new new string create string owned string пустая строка создать строку",
        "Boolean" => "bool true false флаг логический",
        "Literal" => "literal литерал",
        "Unit · ()" => "unit пустой кортеж",
        "+ Add" => "sum plus addition сложить сумма сложение плюс",
        "- Subtract" => "minus difference вычесть разность минус вычитание",
        "* Multiply" => "product times умножить умножение произведение",
        "/ Divide" => "division quotient делить разделить деление",
        "% Remainder" => "mod modulo остаток",
        "== Equal" => "equals compare равно равенство",
        "!= Not equal" => "unequal не равно неравенство",
        "< Less than" => "меньше",
        "> Greater than" => "больше",
        "<= Less or equal" => "не больше меньше равно",
        ">= Greater or equal" => "не меньше больше равно",
        "&& Logical AND" => "and логическое и",
        "|| Logical OR" => "or логическое или",
        "! NOT / complement" => "invert отрицание инверсия",
        "Await · .await" => "async future ожидание дождаться",
        "Propagate error · ?" => "try question propagation проброс ошибки",
        "match" => "switch case pattern guard варианты сопоставление выбор образец",
        "For" => "foreach iterate цикл перебор",
        "While" => "loop цикл пока",
        "Loop" => "infinite бесконечный цикл",
        "Return" => "exit вернуть возврат",
        "break" => "stop прервать выход цикл",
        "continue" => "продолжить итерация",
        "Some" => "option значение присутствует",
        "None" => "option отсутствует пусто",
        "Ok" => "result success успех результат",
        "Err" => "result failure ошибка результат",
        "Make Array" | "Array" => "array list create build массив создать",
        "Get Element" => "GET array vec slice index subscript [ ] получить элемент индекс",
        "Tuple" => "кортеж",
        "Index" => "индекс элемент",
        "Variable" => "переменная",
        "Range" => "диапазон",
        "Decode JSON" => "parse deserialize разобрать десериализация",
        "Encode JSON" => "serialize stringify сериализация",
        "New JSON Object" => "create object объект создать",
        "New JSON Array" => "create array массив создать",
        "Get Field Names" => "keys ключи имена полей",
        "Set Field" => "записать поле",
        "Remove Field" => "удалить поле",
        "Build struct" => "construct структура создать",
        "let" => "binding объявить переменную",
        _ => "",
    }
}

impl Choice {
    pub(super) fn describe(&mut self, settings: &Settings, from: bool, to: bool) {
        let f = self.node.function.as_ref();
        let path = f.map_or_else(
            || format!("{}::{}", self.category, self.title),
            |f| f.path.clone(),
        );
        let template_signature = |legacy_key| {
            let ports = |output| {
                (0..self.node.pin_count(output))
                    .filter_map(|i| {
                        if legacy_key {
                            self.node.pin(i, output).map(|(name, signal)| format!("{name} {signal:?}"))
                        } else {
                            super::super::pin_display::PinView::new(&self.node, i, output, None)
                                .map(|p| p.compact())
                        }
                    }).collect::<Vec<_>>().join(", ")
            };
            format!("{path} · ({}) → ({})", ports(false), ports(true))
        };
        let signature = if let Some(definition) = &self.visual_macro {
            super::super::visual_macros::signature(definition)
        } else if let Some(f) = f {
            let params = f
                .parameters
                .iter()
                .map(|p| format!("{}: {}", p.name, p.rust_type))
                .collect::<Vec<_>>()
                .join(", ");
            format!("{path}({params}) → {}", f.returns)
        } else {
            template_signature(false)
        };
        let docs = f.map_or("", |f| f.docs.summary.lines().next().unwrap_or_default());
        // Existing favorites/recent IDs include the old internal signal spelling.
        let legacy = (f.is_none() && self.visual_macro.is_none()).then(|| template_signature(true));
        let key = format!(
            "{}|{}|{}|{}",
            self.tag, self.category, legacy.as_deref().unwrap_or(&signature), self.node.struct_type
        );
        self.info.favorite = settings.favorite_actions.contains(&key);
        self.info.recent = settings.recent_actions.iter().position(|id| *id == key);
        self.info.key = key;
        self.info.proximity = if self.category.starts_with("Project::") {
            0
        } else if self.category.starts_with("Imported modules") {
            1
        } else if f.is_none() {
            2
        } else {
            3
        };
        self.info.hint = if docs.is_empty() {
            signature
        } else {
            format!("{signature} · {docs}")
        };
        let keywords = if f.is_none() {
            aliases(&self.title)
        } else {
            ""
        };
        self.search = format!(
            "{} {} {} {}",
            self.search, self.info.hint, keywords, self.node.struct_type
        )
        .to_lowercase()
        .replace("project::", "");
        if self.info.unresolved {
            self.info.hint = format!("Type unresolved · {}", self.info.hint);
        }
        if self.info.blocked.is_none() {
            self.info.blocked = if !self.available {
                Some("Unavailable in this function".into())
            } else if from && self.slot.is_none() {
                Some("No compatible input for this output".into())
            } else if to && self.output_slot.is_none() {
                Some("No compatible output for this input".into())
            } else {
                None
            };
        }
        self.available = self.info.blocked.is_none();
    }

    pub(super) fn score(&self, query: &str) -> (bool, u8, bool, u8, bool, usize) {
        let title = self.title.to_lowercase();
        let bare = title.trim_start_matches(|c: char| !c.is_alphanumeric());
        let text = if title == query
            || bare == query
            || (self.title == "Iterate by Reference"
                && matches!(query, ".iter()" | "iter()" | ".iter"))
        {
            0
        } else if title.starts_with(query) || bare.starts_with(query) {
            1
        } else if title.split_whitespace().any(|word| word == query) {
            2
        } else if title.contains(query) {
            3
        } else if self.node.function.is_none()
            && query.split_whitespace().all(|term| {
                title.contains(term) || aliases(&self.title).split_whitespace().any(|a| a == term)
            })
        {
            4
        } else {
            5
        };
        (
            !self.available,
            text,
            self.info.unresolved,
            self.info.proximity,
            !self.info.favorite,
            self.info.recent.unwrap_or(usize::MAX),
        )
    }
}

impl Settings {
    pub(in crate::gpui_editor) fn note_action(&mut self, key: String) {
        self.recent_actions.retain(|k| *k != key);
        self.recent_actions.insert(0, key);
        self.recent_actions.truncate(12);
    }
}

impl super::Editor {
    pub(in crate::gpui_editor) fn save_action_preferences(&self) -> anyhow::Result<()> {
        #[cfg(test)]
        {
            let bytes = serde_json::to_vec(&crate::gpui_editor::SettingsFileRef {
                ui: &self.settings,
                execution: &self.session.execution_preferences,
            })?;
            if let Some(path) = self.settings.action_test_path.as_deref() {
                return blueprint_infrastructure::storage::save_settings_to(path, &bytes);
            }
            let dir = tempfile::tempdir()?;
            blueprint_infrastructure::storage::save_settings_to(&dir.path().join("gpui.json"), &bytes)
        }
        #[cfg(not(test))]
        self.save_settings()
    }
}
