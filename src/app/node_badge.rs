use eframe::egui::{self, RichText};

use crate::{graph::Kind, rust_nodes::RustFunction};

pub(super) fn button(
    ui: &mut egui::Ui,
    label: &str,
    node: (Kind, Option<&RustFunction>),
) -> egui::Response {
    let (kind, function) = node;
    let badge = match function {
        Some(function) => match (function.method, kind == Kind::RustFunctionResult) {
            (true, false) => ("method", "Method · select a call mode"),
            (false, false) => ("fn", "Function · select a call mode"),
            (true, true) => (
                "method value",
                "Method result · evaluates where its value is used",
            ),
            (false, true) => (
                "fn value",
                "Function result · evaluates where its value is used",
            ),
        },
        None => match kind {
            Kind::Print | Kind::Println => ("macro!", "Formatting macro"),
            Kind::Literal | Kind::Unit | Kind::Integer | Kind::Text | Kind::Boolean => {
                ("literal", "Literal value")
            }
            Kind::Add
            | Kind::Operator(_)
            | Kind::Less
            | Kind::Greater
            | Kind::Equal
            | Kind::NotEqual
            | Kind::LessEqual
            | Kind::GreaterEqual => ("op", "Operator"),
            Kind::Variant(_) => ("variant", "Option or Result enum variant"),
            Kind::RustLet | Kind::RustLetElse => ("let", "Variable binding"),
            Kind::VariableSet | Kind::RustAssign(_, _) => ("set", "Variable assignment"),
            Kind::Start
            | Kind::Branch
            | Kind::RustIf
            | Kind::RustElseIf
            | Kind::RustMatch(_)
            | Kind::RustLoop
            | Kind::Loop(_, _) => ("flow", "Control flow"),
            Kind::RustExpr | Kind::RustSyntax => ("expr", "Rust expression"),
            Kind::RustBlock => ("block", "Rust block"),
            Kind::RustStatement | Kind::RustAction(_) => ("stmt", "Rust statement"),
            Kind::RustCall | Kind::RustCallExec | Kind::RustInvoke => ("call", "Callable node"),
            Kind::RustFunctionResult => ("fn value", "Function result"),
            Kind::JsonOp(_) => ("JSON", "JSON operation"),
            Kind::HttpAction(_)
            | Kind::HttpRoute(_)
            | Kind::HttpRouter
            | Kind::HttpRegister
            | Kind::HttpBind
            | Kind::HttpServe
            | Kind::HttpResponse(_) => ("HTTP", "HTTP API node"),
            Kind::HttpJsonObject | Kind::HttpJsonRead => ("JSON", "JSON node"),
        },
    };
    ui.add_sized(
        [ui.available_width(), 26.0],
        egui::Button::new((label, egui::Atom::grow()))
            .right_text(
                RichText::new(badge.0)
                    .monospace()
                    .size(11.0)
                    .color(super::theme::SUBTLE),
            )
            .truncate(),
    )
    .on_hover_text(badge.1)
}
