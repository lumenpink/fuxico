use fuxico_server_rs::{app, Config};

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    let addr = cfg.addr.clone();
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("server-rs: não consegui escutar em {addr}: {e}"));
    println!("fuxico-server-rs escutando em {addr}");
    axum::serve(listener, app(cfg))
        .await
        .expect("server-rs: servidor encerrou com erro");
}
