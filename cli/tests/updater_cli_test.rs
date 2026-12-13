//! Testes de ponta a ponta do updater XDG (#49): subcomandos
//! `config`, `check-update`, `update` e `generate-manifest` do binário
//! `fux`, com XDG temporário e manifesto `file://` local.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(tag: &str) -> PathBuf {
    let n = COUNTER.fetch_add(1, Ordering::SeqCst);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("fux-updater-{}-{}-{}", tag, stamp, n));
    fs::create_dir_all(&dir).unwrap();
    dir
}

struct Sandbox {
    config_home: PathBuf,
    state_home: PathBuf,
    home: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let root = temp_dir("sb");
        let s = Sandbox {
            config_home: root.join("config"),
            state_home: root.join("state"),
            home: root.join("home"),
        };
        fs::create_dir_all(&s.config_home).unwrap();
        fs::create_dir_all(&s.state_home).unwrap();
        fs::create_dir_all(&s.home).unwrap();
        s
    }

    fn config_file(&self) -> PathBuf {
        self.config_home.join("fux").join("config.toml")
    }

    fn state_file(&self) -> PathBuf {
        self.state_home.join("fux").join("update_check.json")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_env(args, &[])
    }

    fn run_env(&self, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_fux"));
        cmd.args(args)
            .env("XDG_CONFIG_HOME", &self.config_home)
            .env("XDG_STATE_HOME", &self.state_home)
            .env("HOME", &self.home)
            .env_remove("FUXICO_CHANNEL")
            .env_remove("FUXICO_UPDATE_BASE_URL")
            .env_remove("FUX_INSTALL_PATH")
            .env("FUX_NO_UPDATE_CHECK", "1");
        for (k, v) in extra_env {
            cmd.env(k, v);
        }
        cmd.output().unwrap()
    }
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

/// Binário falso instalável: script que responde `--version`.
const FAKE_BIN: &[u8] = b"#!/bin/sh\necho \"fux 9.9.9\"\n";
const FAKE_BIN_SHA256: &str = "a29467611ccda6987ab7941cc0c98cb0fc33ac3cce90e6521aa06e4153325140";

fn write_manifest(dir: &Path, version: &str, sha256: &str, size: usize) -> String {
    let artifact_name = format!("fux-{}-linux-amd64", version);
    fs::write(dir.join(&artifact_name), FAKE_BIN).unwrap();
    let base = format!("file://{}", dir.display());
    let manifest = format!(
        r#"{{
  "schema_version": 1,
  "project": "fuxico",
  "channel": "stable",
  "version": "{version}",
  "published_at": "2026-12-13T18:00:00Z",
  "artifacts": [
    {{
      "platform": "linux-amd64",
      "name": "{artifact_name}",
      "url": "{artifact_name}",
      "sha256": "{sha256}",
      "size": {size}
    }}
  ]
}}"#
    );
    fs::write(dir.join("stable.json"), &manifest).unwrap();
    base
}

#[test]
fn config_set_channel_creates_xdg_config_and_preserves_existing_keys() {
    let sb = Sandbox::new();
    // Config pré-existente com chaves da CLI (server/token).
    fs::create_dir_all(sb.config_file().parent().unwrap()).unwrap();
    fs::write(
        sb.config_file(),
        "server = \"https://fuxico.2lp.in\"\ntoken = \"segredo\"\n",
    )
    .unwrap();

    let out = sb.run(&["config", "set-channel", "nightly"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let content = fs::read_to_string(sb.config_file()).unwrap();
    assert!(content.contains("nightly"), "config: {}", content);
    assert!(
        content.contains("https://fuxico.2lp.in"),
        "server preservado: {}",
        content
    );
    assert!(content.contains("segredo"), "token preservado: {}", content);

    let out = sb.run(&["config", "get", "channel"]);
    assert!(stdout(&out).contains("nightly"), "get: {}", stdout(&out));

    let out = sb.run(&["config", "show"]);
    assert!(stdout(&out).contains("nightly"), "show: {}", stdout(&out));
}

#[test]
fn config_pin_unpin_and_toggles() {
    let sb = Sandbox::new();

    let out = sb.run(&["config", "pin", "1.2.3"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let out = sb.run(&["config", "get", "pin"]);
    assert!(stdout(&out).contains("1.2.3"));

    let out = sb.run(&["config", "unpin"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let out = sb.run(&["config", "get", "pinned"]);
    assert!(stdout(&out).contains("false"));

    let out = sb.run(&["config", "set-auto-check", "false"]);
    assert!(out.status.success());
    let out = sb.run(&["config", "get", "auto_check"]);
    assert!(stdout(&out).contains("false"));

    let out = sb.run(&["config", "set-auto-update", "true"]);
    assert!(out.status.success());
    let out = sb.run(&["config", "get", "auto_update"]);
    assert!(stdout(&out).contains("true"));

    let out = sb.run(&["config", "set-channel", "beta"]);
    assert!(!out.status.success(), "canal inválido deve falhar");
}

#[test]
fn check_update_records_state_with_file_manifest() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(&dist, "9.9.9", FAKE_BIN_SHA256, FAKE_BIN.len());

    let out = sb.run(&["check-update", "--base-url", &base]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let state = fs::read_to_string(sb.state_file()).unwrap();
    assert!(
        state.contains("\"update_available\": true"),
        "state: {}",
        state
    );
    assert!(
        state.contains("\"latest_version\": \"9.9.9\""),
        "state: {}",
        state
    );
    assert!(
        state.contains("\"channel\": \"stable\""),
        "state: {}",
        state
    );
    assert!(state.contains("\"pinned\": false"), "state: {}", state);
}

#[test]
fn check_update_respects_pin() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(&dist, "9.9.9", FAKE_BIN_SHA256, FAKE_BIN.len());

    let out = sb.run(&["config", "pin"]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let out = sb.run(&["check-update", "--base-url", &base]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let state = fs::read_to_string(sb.state_file()).unwrap();
    assert!(
        state.contains("\"update_available\": false"),
        "state: {}",
        state
    );
    assert!(state.contains("\"pinned\": true"), "state: {}", state);
}

#[test]
fn update_installs_atomically_and_keeps_backup() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(&dist, "9.9.9", FAKE_BIN_SHA256, FAKE_BIN.len());

    let install = sb.home.join("bin").join("fux");
    fs::create_dir_all(install.parent().unwrap()).unwrap();
    fs::write(&install, b"binario-velho").unwrap();
    let install_str = install.to_string_lossy().to_string();

    let out = sb.run_env(
        &["update", "--base-url", &base],
        &[("FUX_INSTALL_PATH", &install_str)],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let installed = fs::read(&install).unwrap();
    assert_eq!(installed, FAKE_BIN, "binário substituído pelo artefato");
    let backup = fs::read(sb.home.join("bin").join("fux.bak")).unwrap();
    assert_eq!(backup, b"binario-velho", "backup do binário anterior");

    // Sanidade: o instalado responde --version.
    let out = Command::new(&install).arg("--version").output().unwrap();
    assert!(stdout(&out).contains("9.9.9"));
}

#[test]
fn update_aborts_on_sha_mismatch_without_touching_install() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(
        &dist,
        "9.9.9",
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        FAKE_BIN.len(),
    );

    let install = sb.home.join("bin").join("fux");
    fs::create_dir_all(install.parent().unwrap()).unwrap();
    fs::write(&install, b"binario-velho").unwrap();
    let install_str = install.to_string_lossy().to_string();

    let out = sb.run_env(
        &["update", "--base-url", &base],
        &[("FUX_INSTALL_PATH", &install_str)],
    );
    assert!(!out.status.success(), "sha divergente deve falhar");
    assert_eq!(fs::read(&install).unwrap(), b"binario-velho");
    assert!(!sb.home.join("bin").join("fux.bak").exists());
}

#[test]
fn update_blocked_by_pin_without_force() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(&dist, "9.9.9", FAKE_BIN_SHA256, FAKE_BIN.len());

    let out = sb.run(&["config", "pin", "0.3.0"]);
    assert!(out.status.success());

    let install = sb.home.join("bin").join("fux");
    let install_str = install.to_string_lossy().to_string();
    let out = sb.run_env(
        &["update", "--base-url", &base],
        &[("FUX_INSTALL_PATH", &install_str)],
    );
    assert!(
        !out.status.success(),
        "pin deve bloquear update sem --force"
    );
    assert!(!install.exists(), "nada instalado com pin ativo");
}

#[test]
fn channel_precedence_env_over_config() {
    let sb = Sandbox::new();
    let dist = temp_dir("dist");
    let base = write_manifest(&dist, "9.9.9", FAKE_BIN_SHA256, FAKE_BIN.len());
    // Manifesto nightly idêntico, mas versão menor: se o canal resolvido
    // for nightly, latest será 9.9.9 também; o que prova a precedência é
    // o campo channel gravado no estado.
    let nightly = fs::read_to_string(dist.join("stable.json"))
        .unwrap()
        .replace("\"channel\": \"stable\"", "\"channel\": \"nightly\"");
    fs::write(dist.join("nightly.json"), nightly).unwrap();

    let out = sb.run(&["config", "set-channel", "stable"]);
    assert!(out.status.success());
    let out = sb.run_env(
        &["check-update", "--base-url", &base],
        &[("FUXICO_CHANNEL", "nightly")],
    );
    assert!(out.status.success(), "stderr: {}", stderr(&out));
    let state = fs::read_to_string(sb.state_file()).unwrap();
    assert!(
        state.contains("\"channel\": \"nightly\""),
        "state: {}",
        state
    );
}

#[test]
fn generate_manifest_writes_channel_json_with_sha_and_size() {
    let sb = Sandbox::new();
    let dist = temp_dir("gen");
    fs::write(dist.join("fux-9.9.9-linux-amd64"), FAKE_BIN).unwrap();
    let dist_str = dist.to_string_lossy().to_string();

    let out = sb.run(&[
        "generate-manifest",
        "--channel",
        "stable",
        "--version",
        "9.9.9",
        "--dir",
        &dist_str,
        "--published-at",
        "2026-12-13T18:00:00Z",
    ]);
    assert!(out.status.success(), "stderr: {}", stderr(&out));

    let manifest = fs::read_to_string(dist.join("stable.json")).unwrap();
    assert!(manifest.contains("\"project\": \"fuxico\""), "{}", manifest);
    assert!(manifest.contains(FAKE_BIN_SHA256), "{}", manifest);
    assert!(manifest.contains("\"size\": 27"), "{}", manifest);
    assert!(
        manifest.contains("https://banca.2lp.in/downloads/fuxico/stable/fux-9.9.9-linux-amd64"),
        "{}",
        manifest
    );
}
