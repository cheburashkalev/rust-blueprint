use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum EventReentryPolicy {
    Queue,
    Ignore,
    Error,
}

impl EventReentryPolicy {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Queue => "Queue reentrant calls",
            Self::Ignore => "Ignore reentrant calls",
            Self::Error => "Raise on reentry",
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Queue => Self::Ignore,
            Self::Ignore => Self::Error,
            Self::Error => Self::Queue,
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct UserEvent {
    pub reentry: EventReentryPolicy,
    pub dispatch_limit: u16,
}

impl Default for UserEvent {
    fn default() -> Self {
        Self {
            reentry: EventReentryPolicy::Queue,
            dispatch_limit: 256,
        }
    }
}
