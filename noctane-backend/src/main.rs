
use axum::{routing::get, Json, Router};
use serde::Serialize;
use tower_http::cors::CorsLayer;

#[derive(Serialize)]
struct ApiResponse {
    status: String,
    application: String,
}

async fn health() -> Json<ApiResponse> {
    Json(ApiResponse {
        status: "online".into(),
        application: "Noctane Backend".into(),
    })
}

#[tokio::main]
async fn main() {
    let app = Router::new()
        .route("/api/health", get(health))
        .layer(CorsLayer::permissive());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:3000")
        .await
        .expect("Failed to bind address");

    println!("Noctane API running on http://127.0.0.1:3000");

    axum::serve(listener, app)
        .await
        .expect("Server failed");
}
