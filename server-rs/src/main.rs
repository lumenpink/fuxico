use fuxico_server_rs::{app, tokens_cli, Config};

#[tokio::main]
async fn main() {
    let cfg = Config::from_env();
    // CLI de emergência da Cara-Crachá (#91): `tokens ...` roda
    // sobre a loja e sai, sem subir o servidor.
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(|a| a == "tokens").unwrap_or(false) {
        std::process::exit(tokens_cli(&cfg, &args[1..]));
    }
    let addr = cfg.addr.clone();
    let listener = tokio::net::TcpListener::bind(&addr)
        .await
        .unwrap_or_else(|e| panic!("server-rs: não consegui escutar em {addr}: {e}"));
    println!("fuxico-server-rs escutando em {addr}");
    axum::serve(listener, app(cfg))
        .await
        .expect("server-rs: servidor encerrou com erro");
}
