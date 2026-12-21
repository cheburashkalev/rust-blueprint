use serde::{Deserialize, Serialize};

use super::{HttpAction, HttpMethod, Operator, ResponseFormat, Signal};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Kind {
    HttpAction(HttpAction),
    JsonOp(super::JsonOp),
    Start,
    Print,
    Println,
    Branch,
    Sequence(u8),
    Select,
    Literal,
    Unit,
    Integer,
    Text,
    Boolean,
    Add,
    Operator(Operator),
    Less,
    Greater,
    Equal,
    NotEqual,
    LessEqual,
    GreaterEqual,
    Variant(Variant),
    RustExpr,
    RustSyntax,
    RustCall,
    RustCallExec,
    RustFunctionResult,
    RustBlock,
    RustStatement,
    RustAction(RustAction),
    RustAssign(Assignment, bool),
    RustLet,
    VariableSet,
    BreakStruct,
    SetMembers,
    RustLetElse,
    RustIf,
    RustElseIf,
    RustMatch(bool),
    RustInvoke,
    RustLoop,
    Loop(LoopKind, bool),
    HttpRoute(HttpMethod),
    HttpRouter,
    HttpRegister,
    HttpBind,
    HttpServe,
    HttpJsonObject,
    HttpJsonRead,
    HttpResponse(ResponseFormat),
}

impl Kind {
    pub const PALETTE: [(&'static str, &'static [Self]); 9] = [
        ("JSON::Objects", super::JsonOp::OBJECTS),
        ("JSON::Arrays", super::JsonOp::ARRAYS),
        ("JSON::Values", super::JsonOp::VALUES),
        ("JSON::Serialization", super::JsonOp::SERIALIZATION),
        (
            "EXECUTION",
            &[
                Self::Print,
                Self::Println,
                Self::Branch,
                Self::Sequence(2),
                Self::Select,
                Self::RustAction(RustAction::Evaluate(true)),
                Self::RustAction(RustAction::Evaluate(false)),
                Self::RustAction(RustAction::Return(true)),
                Self::RustAction(RustAction::Break(true)),
                Self::RustAction(RustAction::Continue),
            ],
        ),
        (
            "LITERALS",
            &[
                Self::Literal,
                Self::Integer,
                Self::Text,
                Self::Boolean,
                Self::Unit,
            ],
        ),
        ("OPERATORS", Operator::ALL),
        ("OPTION & RESULT", &Self::VARIANTS),
        (
            "RUST",
            &[
                Self::RustExpr,
                Self::RustBlock,
                Self::RustLet,
                Self::RustLetElse,
                Self::RustAction(RustAction::Declaration),
                Self::RustAction(RustAction::Comment),
                Self::RustAction(RustAction::Item),
                Self::RustAction(RustAction::Empty),
                Self::RustStatement,
                Self::RustIf,
                Self::RustElseIf,
                Self::RustMatch(false),
                Self::RustLoop,
                Self::RustAssign(Assignment::Set, true),
                Self::Loop(LoopKind::While, false),
                Self::Loop(LoopKind::For, false),
                Self::Loop(LoopKind::Infinite, false),
            ],
        ),
    ];

    pub const VARIANTS: [Self; 4] = [
        Self::Variant(Variant::Some),
        Self::Variant(Variant::None),
        Self::Variant(Variant::Ok),
        Self::Variant(Variant::Err),
    ];

    pub const fn plugin_id(self) -> Option<&'static str> {
        match self {
            Self::HttpRoute(_)
            | Self::HttpResponse(_)
            | Self::HttpRouter
            | Self::HttpRegister
            | Self::HttpBind
            | Self::HttpJsonObject
            | Self::HttpJsonRead
            | Self::HttpServe => Some("http"),
            _ => None,
        }
    }

    pub const fn comparison(self) -> Option<&'static str> {
        match self {
            Self::JsonOp(_) | Self::HttpAction(_) => None,
            Self::Less => Some("<"),
            Self::Greater => Some(">"),
            Self::Equal => Some("=="),
            Self::NotEqual => Some("!="),
            Self::LessEqual => Some("<="),
            Self::GreaterEqual => Some(">="),
            Self::Start
            | Self::Print
            | Self::Println
            | Self::Branch
            | Self::Sequence(_)
            | Self::Select
            | Self::Literal
            | Self::Unit
            | Self::Integer
            | Self::Text
            | Self::Boolean
            | Self::Add
            | Self::Operator(_)
            | Self::Variant(_)
            | Self::RustExpr
            | Self::RustSyntax
            | Self::RustCall
            | Self::RustCallExec
            | Self::RustFunctionResult
            | Self::RustBlock
            | Self::RustStatement
            | Self::RustAction(_)
            | Self::RustAssign(_, _)
            | Self::RustLet
            | Self::VariableSet
            | Self::BreakStruct
            | Self::SetMembers
            | Self::RustLetElse
            | Self::RustIf
            | Self::RustElseIf
            | Self::RustMatch(_)
            | Self::RustInvoke
            | Self::RustLoop
            | Self::Loop(_, _)
            | Self::HttpRoute(_)
            | Self::HttpRouter
            | Self::HttpRegister
            | Self::HttpBind
            | Self::HttpJsonObject
            | Self::HttpJsonRead
            | Self::HttpServe
            | Self::HttpResponse(_) => None,
        }
    }

    pub const fn name(self) -> &'static str {
        match self {
            Self::JsonOp(op) => op.name(),
            Self::HttpAction(action) => action.name(),
            Self::Start => "Start",
            Self::Print => "Print",
            Self::Println => "println!",
            Self::Branch => "Branch",
            Self::Sequence(_) => "Sequence",
            Self::Select => "Select",
            Self::Literal => "Literal",
            Self::Unit => "Unit · ()",
            Self::Integer => "Integer",
            Self::Text => "Text",
            Self::Boolean => "Boolean",
            Self::Add => "Add",
            Self::Operator(operator) => operator.label(),
            Self::Less => "< Less than",
            Self::Greater => "> Greater than",
            Self::Equal => "== Equal",
            Self::NotEqual => "!= Not equal",
            Self::LessEqual => "<= Less or equal",
            Self::GreaterEqual => ">= Greater or equal",
            Self::Variant(variant) => variant.name(),
            Self::RustExpr => "Rust expression",
            Self::RustSyntax => "Rust syntax",
            Self::RustCall | Self::RustCallExec => "Rust function",
            Self::RustFunctionResult => "Function result",
            Self::RustBlock => "Rust block",
            Self::RustStatement => "Rust statement",
            Self::RustAction(action) => action.name(),
            Self::RustAssign(Assignment::Set, _) => "= Assign",
            Self::RustAssign(operator, _) => operator.symbol(),
            Self::RustLet => "let",
            Self::VariableSet => "Set",
            Self::BreakStruct => "Break Struct",
            Self::SetMembers => "Set Members",
            Self::RustLetElse => "let … else",
            Self::RustIf => "if",
            Self::RustElseIf => "else if",
            Self::RustMatch(_) => "match",
            Self::RustInvoke => "Call",
            Self::RustLoop => "Rust loop",
            Self::Loop(LoopKind::While, _) => "While",
            Self::Loop(LoopKind::For, _) => "For",
            Self::Loop(LoopKind::Infinite, _) => "Loop",
            Self::HttpRoute(_) => "HTTP route",
            Self::HttpRouter => "Router::new",
            Self::HttpRegister => "Router::route",
            Self::HttpBind => "TcpListener::bind",
            Self::HttpServe => "axum::serve",
            Self::HttpJsonObject => "JSON object",
            Self::HttpJsonRead => "Read JSON",
            Self::HttpResponse(ResponseFormat::Json) => "HTTP JSON response",
            Self::HttpResponse(ResponseFormat::Text) => "HTTP text response",
        }
    }

    pub const fn inputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::{Bool, Flow, Int, Listener, Route, Router, Value};
        match self {
            Self::JsonOp(op) => op.inputs(),
            Self::HttpAction(action) => action.inputs(),
            Self::Operator(operator) => operator.inputs(),
            Self::Start
            | Self::Literal
            | Self::Unit
            | Self::Integer
            | Self::Text
            | Self::Boolean
            | Self::HttpRoute(_)
            | Self::HttpRouter
            | Self::HttpBind => &[],
            Self::Print => &[("Exec", Flow), ("Value", Value)],
            Self::Sequence(_) => &[("Exec", Flow)],
            Self::Select => &[("Condition", Bool), ("True", Value), ("False", Value)],
            Self::Branch => &[("Exec", Flow), ("Condition", Bool)],
            Self::Add
            | Self::Less
            | Self::Greater
            | Self::Equal
            | Self::NotEqual
            | Self::LessEqual
            | Self::GreaterEqual => &[("A", Int), ("B", Int)],
            Self::Variant(Variant::None) => &[],
            Self::Variant(Variant::Some | Variant::Ok) => &[("value", Value)],
            Self::Variant(Variant::Err) => &[("error", Value)],
            Self::RustExpr => &[("input", Value)],
            Self::RustCall | Self::RustFunctionResult => &[],
            Self::RustSyntax => &[],
            Self::RustBlock => &[("Exec", Flow), ("input", Value)],
            Self::RustStatement
            | Self::RustLoop
            | Self::Loop(LoopKind::Infinite, _)
            | Self::RustCallExec
            | Self::Println
            | Self::RustInvoke
            | Self::VariableSet => &[("Exec", Flow)],
            Self::SetMembers => &[("Exec", Flow), ("Target", Value)],
            Self::BreakStruct => &[("Struct", Value)],
            Self::Loop(LoopKind::While, _) => &[("Exec", Flow), ("Condition", Bool)],
            Self::Loop(LoopKind::For, _) => &[("Exec", Flow), ("Iterable", Value)],
            Self::RustAssign(_, _) => &[("Exec", Flow), ("Value", Value), ("Target", Value)],
            Self::RustMatch(_) => &[("Exec", Flow), ("Scrutinee", Value)],
            Self::RustAction(action) => {
                if action.has_value() {
                    &[("Exec", Flow), ("Value", Value)]
                } else {
                    &[("Exec", Flow)]
                }
            }
            Self::RustLet | Self::RustLetElse => &[("Exec", Flow), ("Value", Value)],
            Self::RustIf | Self::RustElseIf => &[("Exec", Flow), ("Condition", Bool)],
            Self::HttpResponse(_) => &[("Exec", Flow), ("Body", Value)],
            Self::HttpJsonObject => &[],
            Self::HttpJsonRead => &[("JSON", Signal::JsonInput)],
            Self::HttpRegister => &[("Router", Router), ("Route", Route)],
            Self::HttpServe => &[("Exec", Flow), ("Router", Router), ("Listener", Listener)],
        }
    }

    pub(super) const fn has_syntax_pins(self) -> bool {
        matches!(
            self,
            Self::RustSyntax
                | Self::RustInvoke
                | Self::RustCallExec
                | Self::RustFunctionResult
                | Self::Println
                | Self::VariableSet
        )
    }

    pub const fn outputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::{Bool, Flow, Int, Text};
        match self {
            Self::JsonOp(op) => op.outputs(),
            Self::HttpAction(action) => action.outputs(),
            Self::RustAction(RustAction::FunctionReturn { .. }) => &[],
            Self::Operator(operator) => operator.outputs(),
            Self::Start
            | Self::Print
            | Self::Println
            | Self::RustBlock
            | Self::RustStatement
            | Self::RustAction(_)
            | Self::RustAssign(_, _)
            | Self::RustLet
            | Self::VariableSet
            | Self::SetMembers
            | Self::RustInvoke
            | Self::RustMatch(_) => &[("Then", Flow)],
            Self::RustLetElse => &[("Then", Flow), ("Else", Flow)],
            Self::Select => &[("Value", Signal::Rust)],
            Self::Sequence(count) => {
                const STEPS: &[(&str, Signal)] = &[
                    ("Then 0", Flow),
                    ("Then 1", Flow),
                    ("Then 2", Flow),
                    ("Then 3", Flow),
                    ("Then 4", Flow),
                    ("Then 5", Flow),
                    ("Then 6", Flow),
                    ("Then 7", Flow),
                    ("Then 8", Flow),
                    ("Then 9", Flow),
                    ("Then 10", Flow),
                    ("Then 11", Flow),
                    ("Then 12", Flow),
                    ("Then 13", Flow),
                    ("Then 14", Flow),
                    ("Then 15", Flow),
                    ("Then 16", Flow),
                    ("Then 17", Flow),
                    ("Then 18", Flow),
                    ("Then 19", Flow),
                    ("Then 20", Flow),
                    ("Then 21", Flow),
                    ("Then 22", Flow),
                    ("Then 23", Flow),
                    ("Then 24", Flow),
                    ("Then 25", Flow),
                    ("Then 26", Flow),
                    ("Then 27", Flow),
                    ("Then 28", Flow),
                    ("Then 29", Flow),
                    ("Then 30", Flow),
                    ("Then 31", Flow),
                ];
                if count as usize > STEPS.len() {
                    &[]
                } else {
                    STEPS.split_at(count as usize).0
                }
            }
            Self::Branch | Self::RustIf => &[("True", Flow), ("False", Flow), ("Then", Flow)],
            Self::RustElseIf => &[("True", Flow), ("False", Flow)],
            Self::Loop(LoopKind::For, _) => &[("Body", Flow), ("Then", Flow), ("Item", Signal::Value)],
            Self::RustLoop | Self::Loop(_, _) => &[("Body", Flow), ("Then", Flow)],
            Self::HttpRoute(_) => &[("Then", Flow), ("Body", Text), ("Route", Signal::Route)],
            Self::HttpRouter | Self::HttpRegister => &[("Router", Signal::Router)],
            Self::HttpBind => &[("Listener", Signal::Listener)],
            Self::HttpServe => &[("Then", Flow)],
            Self::BreakStruct => &[("value", Signal::Rust)],
            Self::HttpResponse(_) | Self::HttpJsonRead => &[],
            Self::HttpJsonObject => &[("JSON", Signal::Json)],
            Self::Integer | Self::Add => &[("i64", Int)],
            Self::Unit => &[("()", Signal::Rust)],
            Self::Text => &[("text", Text)],
            Self::Boolean
            | Self::Less
            | Self::Greater
            | Self::Equal
            | Self::NotEqual
            | Self::LessEqual
            | Self::GreaterEqual => &[("bool", Bool)],
            Self::Variant(Variant::Some | Variant::None) => &[("Option", Signal::Rust)],
            Self::Variant(Variant::Ok | Variant::Err) => &[("Result", Signal::Rust)],
            Self::Literal | Self::RustExpr | Self::RustSyntax | Self::RustCall => {
                &[("value", Signal::Rust)]
            }
            Self::RustFunctionResult => &[("Result", Signal::Rust)],
            Self::RustCallExec => &[("Then", Flow), ("Result", Signal::Rust)],
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum LoopKind {
    While,
    For,
    Infinite,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Assignment {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    BitAnd,
    BitOr,
    BitXor,
    Shl,
    Shr,
}

impl Assignment {
    pub const ALL: [Self; 11] = [
        Self::Set,
        Self::Add,
        Self::Sub,
        Self::Mul,
        Self::Div,
        Self::Rem,
        Self::BitAnd,
        Self::BitOr,
        Self::BitXor,
        Self::Shl,
        Self::Shr,
    ];

    pub const fn symbol(self) -> &'static str {
        match self {
            Self::Set => "=",
            Self::Add => "+=",
            Self::Sub => "-=",
            Self::Mul => "*=",
            Self::Div => "/=",
            Self::Rem => "%=",
            Self::BitAnd => "&=",
            Self::BitOr => "|=",
            Self::BitXor => "^=",
            Self::Shl => "<<=",
            Self::Shr => ">>=",
        }
    }

    pub fn compound(operator: &syn::BinOp) -> Option<Self> {
        Some(match operator {
            syn::BinOp::AddAssign(_) => Self::Add,
            syn::BinOp::SubAssign(_) => Self::Sub,
            syn::BinOp::MulAssign(_) => Self::Mul,
            syn::BinOp::DivAssign(_) => Self::Div,
            syn::BinOp::RemAssign(_) => Self::Rem,
            syn::BinOp::BitAndAssign(_) => Self::BitAnd,
            syn::BinOp::BitOrAssign(_) => Self::BitOr,
            syn::BinOp::BitXorAssign(_) => Self::BitXor,
            syn::BinOp::ShlAssign(_) => Self::Shl,
            syn::BinOp::ShrAssign(_) => Self::Shr,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum RustAction {
    Assign(bool),
    Return(bool),
    FunctionReturn { implicit_tail: bool },
    Break(bool),
    Continue,
    Evaluate(bool),
    Declaration,
    Item,
    Comment,
    Empty,
}

impl RustAction {
    const fn name(self) -> &'static str {
        match self {
            Self::Assign(_) => "Assign",
            Self::Return(_) | Self::FunctionReturn { .. } => "Return",
            Self::Break(_) => "break",
            Self::Continue => "continue",
            Self::Evaluate(true) => "Evaluate",
            Self::Evaluate(false) => "Result",
            Self::Declaration => "let declaration",
            Self::Item => "Rust item",
            Self::Comment => "Comment",
            Self::Empty => "Empty block",
        }
    }

    pub const fn has_value(self) -> bool {
        matches!(
            self,
            Self::Assign(_)
                | Self::Return(_)
                | Self::FunctionReturn { .. }
                | Self::Break(_)
                | Self::Evaluate(_)
        )
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Variant {
    Some,
    None,
    Ok,
    Err,
}

impl Variant {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Some => "Some",
            Self::None => "None",
            Self::Ok => "Ok",
            Self::Err => "Err",
        }
    }

    pub const fn type_hint(self) -> Option<&'static str> {
        match self {
            Self::Some => None,
            Self::None => Some("Value type"),
            Self::Ok => Some("Error type"),
            Self::Err => Some("Success type"),
        }
    }
}
