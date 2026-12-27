use super::{HttpMethod, ResponseFormat, Signal};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum HttpAction {
    CreateServer,
    AddRoute(HttpMethod),
    Serve,
    ReadJson,
    MakeJson,
    Respond(ResponseFormat),
}

impl HttpAction {
    pub const fn name(self) -> &'static str {
        match self {
            Self::CreateServer => "Create server",
            Self::AddRoute(_) => "Add route",
            Self::Serve => "Start server",
            Self::ReadJson => "Read JSON",
            Self::MakeJson => "Make JSON",
            Self::Respond(_) => "Return HTTP response",
        }
    }
    pub const fn inputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::*;
        match self {
            Self::CreateServer => &[("Exec", Flow)],
            Self::AddRoute(_) | Self::Serve => &[("Exec", Flow), ("Server", Router)],
            Self::ReadJson => &[("Exec", Flow), ("Body", Text)],
            Self::MakeJson => &[],
            Self::Respond(_) => &[("Exec", Flow), ("Body", Value)],
        }
    }
    pub const fn outputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::*;
        match self {
            Self::CreateServer | Self::AddRoute(_) => &[("Then", Flow), ("Server", Router)],
            Self::ReadJson => &[("Then", Flow)],
            Self::MakeJson => &[("JSON", Json)],
            Self::Serve | Self::Respond(_) => &[],
        }
    }
}
