pub async fn echo(body: String) -> axum::response::Response {
    let json_1: serde_json::Value = match serde_json::from_str(&body) { Ok(value) => value, Err(_) => { return axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, "Invalid JSON request")); } };
    let v1_1 = match json_1.get("message").and_then(serde_json::Value::as_str).map(str::to_owned) { Some(value) => value, None => { return axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, "Invalid JSON request")); } };
    let v1_2 = match json_1.get("count").and_then(serde_json::Value::as_i64) { Some(value) => value, None => { return axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, "Invalid JSON request")); } };
    let v1_3 = match json_1.get("enabled").and_then(serde_json::Value::as_bool) { Some(value) => value, None => { return axum::response::IntoResponse::into_response((axum::http::StatusCode::BAD_REQUEST, "Invalid JSON request")); } };
    let v2 = serde_json::json!({ "message": v1_1, "count": v1_2, "enabled": v1_3 });
    return axum::response::IntoResponse::into_response((axum::http::StatusCode::from_u16(200).unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR), axum::Json(v2)));
}
