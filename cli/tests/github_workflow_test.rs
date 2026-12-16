//! Contrato do espelho de checks no GitHub (ticket #86, onda 2 da CI
//! externa) — ver `docs/dev/ci-e-espelho-github.md`.
//!
//! Trava a equivalência entre o workflow canônico
//! (`.forgejo/workflows/ci.yml`) e o espelho
//! (`.github/workflows/ci.yml`): o espelho contém só os checks, nas
//! imagens herméticas vindas do GHCR, com a guarda de `server_url`,
//! sem segredos e sem nenhum passo de publicação, Banca ou deploy.

use std::fs;
use std::path::PathBuf;

fn raiz() -> PathBuf {
    // CARGO_MANIFEST_DIR = <raiz>/cli
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("cli/ tem diretório pai (a raiz do repo)")
        .to_path_buf()
}

fn canonico() -> String {
    fs::read_to_string(raiz().join(".forgejo/workflows/ci.yml"))
        .expect(".forgejo/workflows/ci.yml deve existir")
}

fn espelho() -> String {
    fs::read_to_string(raiz().join(".github/workflows/ci.yml"))
        .expect(".github/workflows/ci.yml deve existir (espelho de checks do ticket #86)")
}

#[test]
fn espelho_usa_imagens_hermeticas_do_ghcr() {
    let espelho = espelho();
    for imagem in [
        "ghcr.io/lumenpink/gost-ci-php:latest",
        "ghcr.io/lumenpink/gost-ci-rust:latest",
    ] {
        assert!(
            espelho.contains(imagem),
            "espelho deve usar a imagem {imagem} do GHCR"
        );
    }
    assert!(
        !espelho.contains("gambi.2lp.in"),
        "espelho não deve apontar pro registro local da Gambi"
    );
}

#[test]
fn canonico_usa_imagens_hermeticas_do_ghcr() {
    let canonico = canonico();
    for imagem in [
        "ghcr.io/lumenpink/gost-ci-php:latest",
        "ghcr.io/lumenpink/gost-ci-rust:latest",
        "ghcr.io/lumenpink/gost-ci-cross:latest",
    ] {
        assert!(
            canonico.contains(imagem),
            "workflow canônico deve ler a imagem {imagem} do GHCR"
        );
    }
    assert!(
        !canonico.contains("gambi.2lp.in/lumen/gost-ci-"),
        "workflow canônico não deve apontar pro registro local da Gambi"
    );
}

#[test]
fn espelho_tem_guarda_de_server_url() {
    assert!(
        espelho().contains("if: github.server_url == 'https://github.com'"),
        "jobs do espelho precisam da guarda contra o fallback da Forgejo"
    );
}

#[test]
fn espelho_registra_safe_directory_pro_git_do_conteiner() {
    assert!(
        espelho().contains("git config --global --add safe.directory \"$GITHUB_WORKSPACE\""),
        "job em contêiner precisa registrar o safe.directory após o checkout"
    );
}

#[test]
fn espelho_contem_so_os_checks_do_canonico() {
    let espelho = espelho();
    for comando in [
        "composer audit --format=plain",
        "./vendor/bin/pint --test",
        "./scripts/fetch_external_clients.sh bin/.clients",
        "./vendor/bin/pest",
        "bash server-php/tests/audit_cd_workflow.sh",
        "./bin/verify-site.sh",
        "./vendor/bin/psalm",
        "cargo check",
        "cargo clippy --all-targets -- -D warnings",
        "cargo test",
    ] {
        assert!(espelho.contains(comando), "espelho sem o check: {comando}");
    }
}

#[test]
fn espelho_nao_publica_nem_usa_segredos() {
    let espelho = espelho();
    for proibido in [
        "secrets.",
        "cccp package upload",
        "deploy-banca",
        "build-and-deploy-docker",
        "Deploy Documentation Site & Reports to Pages",
        "sonarqube",
        "CLOUDFLARE",
        "notify-banca",
    ] {
        assert!(
            !espelho.contains(proibido),
            "espelho não pode conter publicação/segredo: {proibido}"
        );
    }
    assert!(
        canonico().contains("cccp package upload"),
        "o publish continua no workflow canônico"
    );
    assert!(
        canonico().contains("deploy-banca"),
        "a Banca continua no workflow canônico"
    );
}

#[test]
fn espelho_nao_traz_o_par_de_no_proxy_que_o_github_rejeita() {
    let espelho = espelho();
    assert!(
        !(espelho.contains("no_proxy") && espelho.contains("NO_PROXY")),
        "no_proxy e NO_PROXY juntos no mesmo env invalidam o workflow no GitHub"
    );
}
