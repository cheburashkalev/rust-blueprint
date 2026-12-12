mod health;
mod echo;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let v1 = axum::Router::new();
    let v2 = v1.clone().route("/health", axum::routing::get(health::health));
    let v4 = v2.clone().route("/echo", axum::routing::post(echo::echo));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000").await?;
    println!("Listening on http://{}", listener.local_addr()?);
    axum::serve(listener, v4.clone()).await?;
    Ok(())
}
