pub async fn health() -> axum::response::Response {
    let v1 = "ok";
    let v2 = serde_json::json!({ "status": v1 });
    return axum::response::IntoResponse::into_response((axum::http::StatusCode::from_u16(200).unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR), axum::Json(v2)));
}
