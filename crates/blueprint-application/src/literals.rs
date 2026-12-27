//! Typed argument values shared by the graph, Details, and headless editing.
use crate::{graph::Pin, session::EditorSession};
use anyhow::{Context as _, Result, ensure};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Literal {
    Boolean,
    Number(String),
    Text(bool),
    TextPattern,
    Char,
    Enum(Vec<String>),
}
impl Literal {
    pub fn is_text(&self) -> bool {
        matches!(self, Self::Text(_) | Self::TextPattern)
    }

    pub fn preserves_newlines(&self) -> bool {
        self.is_text() || matches!(self, Self::Char)
    }

    pub fn multiline(&self, displayed: &str) -> bool {
        self.preserves_newlines() && displayed.contains(['\n', '\r'])
    }

    pub fn edits_inline(&self, displayed: &str) -> bool {
        !matches!(self, Self::Boolean | Self::Enum(_)) && !self.multiline(displayed)
    }

    /// Decode only representations that this typed editor owns. Arbitrary
    /// existing Rust stays verbatim in the graph and is never editable text.
    pub fn stored_text(&self, raw: &str) -> Option<String> {
        match self {
            Self::Text(owned) => string_literal_value(raw, *owned),
            Self::TextPattern => string_literal_value(raw, false),
            Self::Boolean => syn::parse_str::<syn::LitBool>(raw)
                .ok()
                .map(|v| v.value.to_string()),
            Self::Char => syn::parse_str::<syn::LitChar>(raw)
                .ok()
                .filter(|v| v.suffix().is_empty())
                .map(|v| v.value().to_string()),
            Self::Number(ty) => {
                let expr = syn::parse_str::<syn::Expr>(raw).ok()?;
                let (lit, minus) = match expr {
                    syn::Expr::Lit(v) => (v.lit, ""),
                    syn::Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => {
                        let syn::Expr::Lit(v) = *u.expr else {
                            return None;
                        };
                        (v.lit, "-")
                    }
                    _ => return None,
                };
                let (value, suffix) = match &lit {
                    syn::Lit::Int(v) => (v.base10_digits(), v.suffix()),
                    syn::Lit::Float(v) => (v.base10_digits(), v.suffix()),
                    _ => return None,
                };
                if !(suffix.is_empty() || suffix == ty || ty == "number") {
                    return None;
                }
                let value = format!("{minus}{value}");
                self.parse(&value).ok().map(|_| value)
            }
            Self::Enum(options) => options
                .iter()
                .find(|option| option.as_str() == raw.trim())
                .cloned(),
        }
    }

    pub fn caption(&self, source: Option<&str>) -> String {
        if let Some(raw) = source {
            return self.stored_text(raw).map_or_else(
                || "Replace value…".into(),
                |value| {
                    if value.is_empty() {
                        "\"\"".into()
                    } else {
                        value.escape_debug().to_string()
                    }
                },
            );
        }
        match self {
            Self::TextPattern => "+ text (&str)".into(),
            Self::Text(_) => "+ text".into(),
            Self::Char => "+ char".into(),
            Self::Boolean => "Set true".into(),
            Self::Number(ty) => format!("+ {ty}"),
            Self::Enum(_) => "Choose value".into(),
        }
    }

    pub fn parse(&self, raw: &str) -> Result<String> {
        let text = raw.trim();
        match self {
            Self::Text(_) | Self::TextPattern => {
                let quoted = format!("{raw:?}");
                Ok(if matches!(self, Self::Text(true)) {
                    format!("::std::string::String::from({quoted})")
                } else {
                    quoted
                })
            }
            Self::Char => {
                let mut characters = raw.chars();
                let ch = characters.next().context("Enter one character")?;
                ensure!(
                    characters.next().is_none(),
                    "Enter one character without quotes"
                );
                Ok(format!("{ch:?}"))
            }
            Self::Boolean => Ok(text
                .parse::<bool>()
                .context("Use true or false")?
                .to_string()),
            Self::Enum(options) => options
                .iter()
                .find(|o| o.as_str() == text || o.rsplit("::").next() == Some(text))
                .cloned()
                .context("Choose a listed variant"),
            Self::Number(ty) => {
                ensure!(
                    !text.starts_with('_') && !text.starts_with("+_") && !text.starts_with("-_"),
                    "Expected a number"
                );
                let number = text.replace('_', "");
                let valid = match ty.as_str() {
                    "f32" => number.parse::<f32>().is_ok_and(f32::is_finite),
                    "f64" => number.parse::<f64>().is_ok_and(f64::is_finite),
                    "number" => {
                        number.parse::<i128>().is_ok()
                            || number.parse::<u128>().is_ok()
                            || (number.contains(['.', 'e', 'E'])
                                && number.parse::<f64>().is_ok_and(f64::is_finite))
                    }
                    "i8" => number.parse::<i8>().is_ok(),
                    "i16" => number.parse::<i16>().is_ok(),
                    "i32" => number.parse::<i32>().is_ok(),
                    "i64" => number.parse::<i64>().is_ok(),
                    "i128" => number.parse::<i128>().is_ok(),
                    "isize" => number.parse::<isize>().is_ok(),
                    "u8" => number.parse::<u8>().is_ok(),
                    "u16" => number.parse::<u16>().is_ok(),
                    "u32" => number.parse::<u32>().is_ok(),
                    "u64" => number.parse::<u64>().is_ok(),
                    "u128" => number.parse::<u128>().is_ok(),
                    "usize" => number.parse::<usize>().is_ok(),
                    _ => false,
                };
                ensure!(valid, "Invalid or out-of-range {ty} value");
                let mut source = number.trim_start_matches('+').to_owned();
                if source.starts_with('.') {
                    source.insert(0, '0');
                } else if source.starts_with("-.") {
                    source.insert(1, '0');
                }
                if ty.starts_with('f') && !source.contains(['.', 'e', 'E']) {
                    source.push_str(".0");
                }
                ensure!(
                    matches!(
                        syn::parse_str::<syn::Expr>(&source)?,
                        syn::Expr::Lit(_) | syn::Expr::Unary(_)
                    ),
                    "Expected a numeric literal"
                );
                Ok(source)
            }
        }
    }
}

pub fn string_literal_value(raw: &str, owned: bool) -> Option<String> {
    let raw = raw.trim();
    if !owned {
        return syn::parse_str::<syn::LitStr>(raw).ok().map(|s| s.value());
    }
    let syn::Expr::Call(call) = syn::parse_str::<syn::Expr>(raw).ok()? else {
        return None;
    };
    let syn::Expr::Path(path) = *call.func else {
        return None;
    };
    let path = quote::ToTokens::to_token_stream(&path)
        .to_string()
        .replace(' ', "");
    if !matches!(
        path.as_str(),
        "String::from"
            | "::std::string::String::from"
            | "std::string::String::from"
            | "::alloc::string::String::from"
            | "alloc::string::String::from"
    ) || call.args.len() != 1
    {
        return None;
    }
    let syn::Expr::Lit(arg) = call.args.first()? else {
        return None;
    };
    let syn::Lit::Str(text) = &arg.lit else {
        return None;
    };
    Some(text.value())
}

impl EditorSession {
    /// Change a typed, unconnected input. Existing arbitrary Rust is kept
    /// verbatim unless explicitly replaced with a value of the selected kind.
    pub fn set_typed_input(
        &mut self,
        pin: Pin,
        kind: &Literal,
        text: Option<&str>,
    ) -> Result<bool> {
        if let Some(reason) = self
            .document
            .as_ref()
            .and_then(crate::Document::read_only_reason)
        {
            anyhow::bail!("Read only. {reason}");
        }
        ensure!(
            !self.graph.links.iter().any(|link| link.to == pin),
            "Disconnect this input before editing"
        );
        if text.is_some() {
            self.validate_break_value(pin)?;
        }
        let node = self
            .graph
            .nodes
            .get_mut(&pin.node)
            .context("Missing node")?;
        let value = if let Some(text) = text {
            Some(kind.parse(text)?)
        } else {
            ensure!(
                node.default_at(pin.slot)
                    .is_none_or(|raw| kind.stored_text(raw).is_some()),
                "Saved expressions are read-only; replace with a typed value or connect a wire"
            );
            None
        };
        if node.default_at(pin.slot) == value.as_deref() {
            return Ok(false);
        }
        node.set_default(pin.slot, value)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        analysis::Analyzer,
        graph::{Graph, Kind, Node},
        plugins::Plugins,
    };

    #[test]
    fn headless_typed_input_rejects_invalid_edits_and_preserves_legacy_text() -> Result<()> {
        let mut session =
            EditorSession::new(Graph::empty(), Plugins::default(), Analyzer::default());
        let id = session.graph.place(Node::new(Kind::Print), [0., 0.])?;
        // Print's Value is separate from its execution input.
        let pin = Pin { node: id, slot: 1 };
        let legacy = "concat!(\"a\", \"b\")";
        session
            .graph
            .nodes
            .get_mut(&id)
            .context("node")?
            .set_default(pin.slot, Some(legacy.to_owned()))?;
        session.checkpoint("import", vec![])?;
        let original = session.graph.clone();
        assert!(
            session
                .set_typed_input(pin, &Literal::Text(false), None)
                .is_err()
        );
        assert!(
            session
                .set_typed_input(pin, &Literal::Number("u8".into()), Some("300"))
                .is_err()
        );
        assert_eq!(session.graph, original);
        let text = "typed \"value\" \n";
        assert!(session.set_typed_input(pin, &Literal::Text(false), Some(text))?);
        assert!(session.checkpoint("value", vec![])?);
        assert_eq!(
            Literal::Text(false)
                .stored_text(
                    session.graph.nodes[&id]
                        .default_at(pin.slot)
                        .context("default")?
                )
                .as_deref(),
            Some(text)
        );
        assert_eq!(session.edit_history.undo_len(), 2);
        Ok(())
    }
}
