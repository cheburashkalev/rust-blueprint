use serde::{Deserialize, Serialize};

use super::{Kind, Signal};

macro_rules! operators {
    ($($variant:ident => ($symbol:literal, $label:literal),)+) => {
        #[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
        pub enum Operator { $($variant,)+ }

        impl Operator {
            pub const ALL: &[Kind] = &[$(Kind::Operator(Self::$variant),)+];

            pub const fn symbol(self) -> &'static str {
                match self { $(Self::$variant => $symbol,)+ }
            }

            pub const fn label(self) -> &'static str {
                match self { $(Self::$variant => $label,)+ }
            }
        }
    };
}

operators! {
    Add => ("+", "+ Add"),
    Subtract => ("-", "- Subtract"),
    Multiply => ("*", "* Multiply"),
    Divide => ("/", "/ Divide"),
    Remainder => ("%", "% Remainder"),
    Equal => ("==", "== Equal"),
    NotEqual => ("!=", "!= Not equal"),
    Less => ("<", "< Less than"),
    Greater => (">", "> Greater than"),
    LessEqual => ("<=", "<= Less or equal"),
    GreaterEqual => (">=", ">= Greater or equal"),
    And => ("&&", "&& Logical AND"),
    Or => ("||", "|| Logical OR"),
    Not => ("!", "! NOT / complement"),
    BitAnd => ("&", "& Bitwise AND"),
    BitOr => ("|", "| Bitwise OR"),
    BitXor => ("^", "^ Bitwise XOR"),
    ShiftLeft => ("<<", "<< Shift left"),
    ShiftRight => (">>", ">> Shift right"),
    Negate => ("-", "- Negate"),
    Dereference => ("*", "* Dereference"),
    Await => (".await", "Await · .await"),
    Try => ("?", "Propagate error · ?"),
}

impl Operator {
    pub fn from_symbol(symbol: &str, unary: bool) -> Option<Self> {
        Self::ALL.iter().find_map(|&kind| match kind {
            Kind::Operator(op) if op.symbol() == symbol && op.is_unary() == unary => Some(op),
            _ => None,
        })
    }

    pub const fn is_unary(self) -> bool {
        matches!(
            self,
            Self::Not | Self::Negate | Self::Dereference | Self::Await | Self::Try
        )
    }

    pub const fn inputs(self) -> &'static [(&'static str, Signal)] {
        match self {
            Self::And | Self::Or => &[("Left", Signal::Bool), ("Right", Signal::Bool)],
            Self::Await => &[("Future", Signal::Value)],
            Self::Try => &[("Result / Option", Signal::Value)],
            Self::Not | Self::Negate | Self::Dereference => &[("Operand", Signal::Value)],
            _ => &[("Left", Signal::Value), ("Right", Signal::Value)],
        }
    }

    pub const fn outputs(self) -> &'static [(&'static str, Signal)] {
        match self {
            Self::And
            | Self::Or
            | Self::Equal
            | Self::NotEqual
            | Self::Less
            | Self::Greater
            | Self::LessEqual
            | Self::GreaterEqual => &[("bool", Signal::Bool)],
            _ => &[("Result", Signal::Rust)],
        }
    }
}
