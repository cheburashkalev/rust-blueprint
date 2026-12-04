use super::{JsonFieldType, Kind, Signal};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum JsonOp {
    Decode,
    Encode,
    Pretty,
    Object,
    Array,
    Null,
    Wrap,
    Type,
    IsNull,
    Keys,
    Has,
    Get(JsonFieldType),
    Set,
    Remove,
    Merge,
    As(JsonFieldType),
    Append,
    At,
    Length,
}

use JsonFieldType as T;
use JsonOp as J;
use Kind::JsonOp as Op;

impl super::Graph {
    pub fn uses_json_values(&self) -> bool {
        self.nodes.values().any(|n| {
            matches!(
                n.kind,
                Kind::JsonOp(_)
                    | Kind::HttpAction(super::HttpAction::MakeJson | super::HttpAction::ReadJson)
            )
        })
    }
}

impl JsonOp {
    pub const OBJECTS: &'static [Kind] = &[
        Op(J::Object),
        Op(J::Keys),
        Op(J::Has),
        Op(J::Get(T::Json)),
        Op(J::Get(T::Text)),
        Op(J::Get(T::Integer)),
        Op(J::Get(T::Number)),
        Op(J::Get(T::Boolean)),
        Op(J::Get(T::Array)),
        Op(J::Get(T::Object)),
        Op(J::Set),
        Op(J::Remove),
        Op(J::Merge),
    ];
    pub const ARRAYS: &'static [Kind] = &[Op(J::Array), Op(J::Append), Op(J::At), Op(J::Length)];
    pub const VALUES: &'static [Kind] = &[
        Op(J::Wrap),
        Op(J::Null),
        Op(J::IsNull),
        Op(J::Type),
        Op(J::As(T::Text)),
        Op(J::As(T::Integer)),
        Op(J::As(T::Number)),
        Op(J::As(T::Boolean)),
        Op(J::As(T::Array)),
        Op(J::As(T::Object)),
    ];
    pub const SERIALIZATION: &'static [Kind] = &[Op(J::Decode), Op(J::Encode), Op(J::Pretty)];

    pub const fn name(self) -> &'static str {
        match self {
            J::Decode => "Decode JSON",
            J::Encode => "Encode JSON",
            J::Pretty => "Encode JSON (pretty)",
            J::Object => "New JSON Object",
            J::Array => "New JSON Array",
            J::Null => "JSON Null",
            J::Wrap => "To JSON Value",
            J::Type => "JSON Value Type",
            J::IsNull => "Is JSON Null",
            J::Keys => "Get Field Names",
            J::Has => "Has Field",
            J::Set => "Set Field",
            J::Remove => "Remove Field",
            J::Merge => "Merge Objects",
            J::Get(T::Text) => "Get String Field",
            J::Get(T::Integer) => "Get Integer Field",
            J::Get(T::Number) => "Get Number Field",
            J::Get(T::Boolean) => "Get Boolean Field",
            J::Get(T::Json) => "Get Field",
            J::Get(T::Object) => "Get Object Field",
            J::Get(T::Array) => "Get Array Field",
            J::As(T::Text) => "As String",
            J::As(T::Integer) => "As Integer",
            J::As(T::Number) => "As Number",
            J::As(T::Boolean) => "As Boolean",
            J::As(T::Array) => "As Array",
            J::As(T::Object) => "As Object",
            J::As(T::Json) => "As JSON",
            J::Append => "Append Array Item",
            J::At => "Get Array Item",
            J::Length => "Array Length",
        }
    }

    pub const fn has_field_name(self) -> bool {
        matches!(self, J::Has | J::Get(_) | J::Set | J::Remove)
    }

    pub const fn inputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::*;
        match self {
            J::Decode => &[("Text", Text)],
            J::Wrap => &[("Value", Value)],
            J::Object | J::Array | J::Null => &[],
            J::Has | J::Get(_) | J::Remove => &[("Object", Json), ("Field name", Text)],
            J::Set => &[("Object", Json), ("Field name", Text), ("Value", Value)],
            J::Merge => &[("Object", Json), ("Other", Json), ("Overwrite", Bool)],
            J::At => &[("Array", Json), ("Index", Int)],
            J::Append => &[("Array", Json), ("Item", Value)],
            J::Length => &[("Array", Json)],
            J::Keys => &[("Object", Json)],
            J::Encode | J::Pretty | J::IsNull | J::Type | J::As(_) => &[("JSON", Json)],
        }
    }

    pub const fn outputs(self) -> &'static [(&'static str, Signal)] {
        use Signal::*;
        match self {
            J::Get(T::Text) | J::As(T::Text) => &[("String", Text), ("Success", Bool)],
            J::Get(T::Integer) | J::As(T::Integer) => &[("Integer", Int), ("Success", Bool)],
            J::Length => &[("Count", Int), ("Success", Bool)],
            J::Get(T::Number) | J::As(T::Number) => &[("Number", Float), ("Success", Bool)],
            J::Get(T::Boolean) | J::As(T::Boolean) => &[("Boolean", Bool), ("Success", Bool)],
            J::Decode
            | J::Get(_)
            | J::As(_)
            | J::Keys
            | J::At
            | J::Set
            | J::Remove
            | J::Append
            | J::Merge => &[("JSON", Json), ("Success", Bool)],
            J::Encode | J::Pretty | J::Type => &[("Text", Text)],
            J::IsNull | J::Has => &[("Result", Bool)],
            J::Object | J::Array | J::Null | J::Wrap => &[("JSON", Json)],
        }
    }
}
