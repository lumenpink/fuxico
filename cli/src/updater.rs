//! Updater soberano (#49): manifesto da Banca v1, `check-update`,
//! `update` atômico, `generate-manifest`, subcomandos `config` e
//! checagem de startup da CLI `fux`.
//!
//! Contrato em `docs/specs/49-updater-opendesktop-xdg.md` (padrão do
//! mocambo#12, contrato de manifesto idêntico). Tudo é exercitável sem
//! a Banca ao vivo: a base pode ser `file://` (espelho local) e os
//! testes usam fixtures em disco.

use crate::user_config::{
    Channel, UpdateSettings, config_path, effective_channel, load_settings, process_env, set_key,
    state_path,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

type UpResult<T> = Result<T, Box<dyn std::error::Error>>;

pub const DEFAULT_BASE_URL: &str = "https://banca.2lp.in/downloads/fuxico";
pub const PLATFORMS: [&str; 3] = ["linux-amd64", "linux-arm64", "windows-amd64"];
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artifact {
    pub platform: String,
    pub name: String,
    pub url: String,
    pub sha256: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema_version: u32,
    pub project: String,
    pub channel: Channel,
    pub version: String,
    pub published_at: String,
    pub artifacts: Vec<Artifact>,
}

// Channel viaja no JSON como "stable"/"nightly".
impl Serialize for Channel {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for Channel {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Channel::from_str(&raw).map_err(serde::de::Error::custom)
    }
}

impl Manifest {
    pub fn parse(raw: &str) -> UpResult<Self> {
        let manifest: Manifest = serde_json::from_str(raw)?;
        if manifest.schema_version != 1 {
            return Err(format!(
                "schema_version de manifesto não suportado: {} (esperado 1)",
                manifest.schema_version
            )
            .into());
        }
        if manifest.project != "fuxico" {
            return Err(format!("manifesto de outro projeto: {}", manifest.project).into());
        }
        Ok(manifest)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_default()
    }

    pub fn artifact_for(&self, platform: &str) -> Option<&Artifact> {
        self.artifacts.iter().find(|a| a.platform == platform)
    }
}

/// Estado persistido em `$XDG_STATE_HOME/fux/update_check.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateCheck {
    pub checked_at_unix: u64,
    pub channel: String,
    pub current_version: String,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub pinned: bool,
}

impl UpdateCheck {
    pub fn load(path: &Path) -> UpResult<Self> {
        Ok(serde_json::from_str(&std::fs::read_to_string(path)?)?)
    }

    pub fn load_opt(path: &Path) -> Option<Self> {
        Self::load(path).ok()
    }

    /// Gravação atômica: temporário no mesmo diretório + rename.
    pub fn save(&self, path: &Path) -> UpResult<()> {
        let dir = path.parent().ok_or("caminho de estado sem diretório pai")?;
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(".update_check.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(self)?)?;
        std::fs::rename(&tmp, path)?;
        Ok(())
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

/// Confere tamanho e sha256 do artefato **antes** de qualquer escrita.
pub fn verify_artifact(bytes: &[u8], artifact: &Artifact) -> UpResult<()> {
    if bytes.len() as u64 != artifact.size {
        return Err(format!(
            "tamanho divergente para {}: esperado {}, recebido {}",
            artifact.name,
            artifact.size,
            bytes.len()
        )
        .into());
    }
    let digest = sha256_hex(bytes);
    if digest != artifact.sha256.to_ascii_lowercase() {
        return Err(format!(
            "sha256 divergente para {}: esperado {}, calculado {}",
            artifact.name, artifact.sha256, digest
        )
        .into());
    }
    Ok(())
}

fn parse_version(raw: &str) -> (Vec<u64>, Option<u64>) {
    let sem_build = raw.split('+').next().unwrap_or("");
    let mut partes = sem_build.split('-');
    let core_raw = partes.next().unwrap_or("");
    let core: Vec<u64> = core_raw
        .split('.')
        .map(|p| p.parse::<u64>().unwrap_or(0))
        .collect();
    // Sufixo CCCP: `-dev.<n>` (o nightly da CI acrescenta
    // `-dev.<data>.<hash>` depois; o primeiro `dev.` manda).
    let mut dev: Option<u64> = None;
    for parte in partes {
        let resto = parte
            .strip_prefix("dev.")
            .or_else(|| parte.strip_prefix("dev"));
        if let Some(resto) = resto
            && let Some(n) = resto.split('.').next().and_then(|n| n.parse::<u64>().ok())
        {
            dev = Some(n);
            break;
        }
    }
    (core, dev)
}

/// Ordem: núcleo numérico; `-dev.<n>` antes da release do mesmo
/// núcleo, entre devs pelo `<n>`; build (`+...`) ignorado.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let (core_a, dev_a) = parse_version(a);
    let (core_b, dev_b) = parse_version(b);
    let len = core_a.len().max(core_b.len());
    for i in 0..len {
        let x = core_a.get(i).copied().unwrap_or(0);
        let y = core_b.get(i).copied().unwrap_or(0);
        match x.cmp(&y) {
            Ordering::Equal => continue,
            other => return other,
        }
    }
    match (dev_a, dev_b) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(x), Some(y)) => x.cmp(&y),
    }
}

pub fn current_platform() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "linux-amd64",
        ("linux", "aarch64") => "linux-arm64",
        ("windows", "x86_64") => "windows-amd64",
        _ => "unknown",
    }
}

pub fn manifest_url(base: &str, channel: Channel) -> String {
    format!("{}/{}.json", base.trim_end_matches('/'), channel.as_str())
}

fn resolve_url(base: &str, url: &str) -> String {
    if url.starts_with("http://") || url.starts_with("https://") || url.starts_with("file://") {
        url.to_string()
    } else {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            url.trim_start_matches('/')
        )
    }
}

/// Busca bytes de uma URL http(s) ou de um espelho local (`file://`
/// ou caminho). Timeout curto: checagem nunca pode pendurar a CLI.
pub fn fetch_bytes(source: &str, timeout: Duration) -> UpResult<Vec<u8>> {
    if source.starts_with("http://") || source.starts_with("https://") {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(timeout))
            .build()
            .new_agent();
        let mut response = agent.get(source).call()?;
        Ok(response.body_mut().read_to_vec()?)
    } else {
        let path = source.strip_prefix("file://").unwrap_or(source);
        Ok(std::fs::read(path)?)
    }
}

pub struct CheckRequest {
    pub base_url: String,
    pub channel: Channel,
    pub force: bool,
    pub current_version: String,
    pub settings: UpdateSettings,
    pub state_path: PathBuf,
    pub now_unix: u64,
}

pub fn fetch_manifest(base_url: &str, channel: Channel, timeout: Duration) -> UpResult<Manifest> {
    let bytes = fetch_bytes(&manifest_url(base_url, channel), timeout)?;
    let manifest = Manifest::parse(&String::from_utf8(bytes)?)?;
    if manifest.channel != channel {
        return Err(format!(
            "manifesto do canal {} servido como {}",
            channel.as_str(),
            manifest.channel.as_str()
        )
        .into());
    }
    Ok(manifest)
}

/// Checa o canal, grava `update_check.json` e devolve o estado.
/// Pinado sem `--force`: registra, mas nunca marca update.
pub fn check_update(req: &CheckRequest) -> UpResult<UpdateCheck> {
    let manifest = fetch_manifest(&req.base_url, req.channel, Duration::from_secs(30))?;
    let blocked = req.settings.updates_blocked(req.force);
    let update_available =
        !blocked && compare_versions(&manifest.version, &req.current_version) == Ordering::Greater;
    let check = UpdateCheck {
        checked_at_unix: req.now_unix,
        channel: req.channel.as_str().to_string(),
        current_version: req.current_version.clone(),
        latest_version: Some(manifest.version),
        update_available,
        pinned: req.settings.is_pinned(),
    };
    check.save(&req.state_path)?;
    Ok(check)
}

pub enum UpdateOutcome {
    Updated { version: String, backup: PathBuf },
    AlreadyCurrent { version: String },
}

pub struct UpdateRequest {
    pub base_url: String,
    pub channel: Channel,
    pub force: bool,
    pub current_version: String,
    pub settings: UpdateSettings,
    pub target: PathBuf,
}

/// Baixa, confere (tamanho + sha256) e instala atomicamente.
pub fn run_update(req: &UpdateRequest) -> UpResult<UpdateOutcome> {
    if req.settings.updates_blocked(req.force) {
        return Err("atualização bloqueada por pin (use `fux config unpin` ou `--force`)".into());
    }
    let manifest = fetch_manifest(&req.base_url, req.channel, Duration::from_secs(30))?;
    if compare_versions(&manifest.version, &req.current_version) != Ordering::Greater {
        return Ok(UpdateOutcome::AlreadyCurrent {
            version: req.current_version.clone(),
        });
    }
    let platform = current_platform();
    let artifact = manifest
        .artifact_for(platform)
        .ok_or_else(|| format!("manifesto sem artefato para {platform}"))?;
    let bytes = fetch_bytes(
        &resolve_url(&req.base_url, &artifact.url),
        Duration::from_secs(300),
    )?;
    let backup = install_update(&bytes, artifact, &req.target)?;
    Ok(UpdateOutcome::Updated {
        version: manifest.version,
        backup,
    })
}

/// Instalação atômica: temporário no mesmo diretório, chmod +x,
/// backup do atual, rename e sanidade (`--version`); falha depois do
/// backup restaura o backup (rollback).
pub fn install_update(bytes: &[u8], artifact: &Artifact, target: &Path) -> UpResult<PathBuf> {
    verify_artifact(bytes, artifact)?;
    let dir = target
        .parent()
        .ok_or("destino de instalação sem diretório pai")?;
    std::fs::create_dir_all(dir)?;
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "fux".to_string());
    let backup = dir.join(format!("{file_name}.bak"));
    let had_previous = target.exists();
    if had_previous {
        std::fs::copy(target, &backup)?;
    }

    let tmp = dir.join(format!(".{file_name}.tmp-{}", std::process::id()));
    let install = (|| -> UpResult<()> {
        std::fs::write(&tmp, bytes)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&tmp, target)?;
        let status = std::process::Command::new(target).arg("--version").output();
        match status {
            Ok(out) if out.status.success() => Ok(()),
            Ok(out) => Err(format!(
                "binário instalado falhou no --version (status {})",
                out.status
            )
            .into()),
            Err(e) => Err(format!("binário instalado não executou: {e}").into()),
        }
    })();

    if let Err(e) = install {
        let _ = std::fs::remove_file(&tmp);
        if had_previous {
            // Rollback: restaura o binário anterior.
            let _ = std::fs::rename(&backup, target)
                .or_else(|_| std::fs::copy(&backup, target).map(|_| ()));
        } else {
            let _ = std::fs::remove_file(target);
        }
        return Err(e);
    }
    Ok(backup)
}

/// Gera o manifesto de um canal a partir dos binários puros
/// `fux-<versão>-<plataforma>` presentes em `dir`.
pub fn build_manifest(
    channel: Channel,
    version: &str,
    dir: &Path,
    base_url: &str,
    published_at: &str,
) -> UpResult<Manifest> {
    let prefix = format!("fux-{version}-");
    let mut artifacts: Vec<Artifact> = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(platform) = name.strip_prefix(&prefix) else {
            continue;
        };
        if !PLATFORMS.contains(&platform) {
            continue;
        }
        let bytes = std::fs::read(entry.path())?;
        artifacts.push(Artifact {
            platform: platform.to_string(),
            url: format!(
                "{}/{}/{}",
                base_url.trim_end_matches('/'),
                channel.as_str(),
                name
            ),
            sha256: sha256_hex(&bytes),
            size: bytes.len() as u64,
            name,
        });
    }
    artifacts.sort_by(|a, b| a.platform.cmp(&b.platform));
    if artifacts.is_empty() {
        return Err(format!("nenhum artefato {prefix}<plataforma> em {}", dir.display()).into());
    }
    Ok(Manifest {
        schema_version: 1,
        project: "fuxico".to_string(),
        channel,
        version: version.to_string(),
        published_at: published_at.to_string(),
        artifacts,
    })
}

/// Destino da instalação: `~/.local/bin/fux`
/// (`FUX_INSTALL_PATH` sobrescreve, para testes e espelhos).
pub fn install_path(env: &HashMap<String, String>) -> PathBuf {
    if let Some(raw) = env.get("FUX_INSTALL_PATH")
        && !raw.trim().is_empty()
    {
        return PathBuf::from(raw.trim());
    }
    let home = env.get("HOME").map(String::as_str).unwrap_or("");
    PathBuf::from(home).join(".local/bin/fux")
}

pub fn base_url_from(env: &HashMap<String, String>, flag: Option<&str>) -> String {
    if let Some(raw) = flag {
        return raw.to_string();
    }
    if let Some(raw) = env.get("FUXICO_UPDATE_BASE_URL")
        && !raw.trim().is_empty()
    {
        return raw.trim().to_string();
    }
    DEFAULT_BASE_URL.to_string()
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// RFC 3339 UTC a partir do relógio do sistema (para o manifesto).
pub fn rfc3339_now() -> String {
    let secs = now_unix();
    let days = (secs / 86_400) as i64;
    let rest = secs % 86_400;
    // Algoritmo civil-from-days (Howard Hinnant, domínio público).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!(
        "{year:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

/// Checagem de startup (#49 item 4): thread destacada, não-bloqueante,
/// alerta discreto só em stderr, silêncio se pinado ou dentro do
/// intervalo. Com `auto_update`, aplica para o próximo arranque.
/// `FUX_NO_UPDATE_CHECK=1` desliga tudo (testes e scripts).
pub fn startup_check_async() {
    let env = process_env();
    if env.contains_key("FUX_NO_UPDATE_CHECK") {
        return;
    }
    let settings = match load_settings(&config_path(&env)) {
        Ok(s) => s,
        Err(_) => return,
    };
    if !settings.auto_check && !settings.auto_update {
        return;
    }
    if settings.is_pinned() {
        return;
    }
    let state = state_path(&env);
    let now = now_unix();
    if let Some(last) = UpdateCheck::load_opt(&state) {
        let interval_secs = settings.check_interval_hours.saturating_mul(3600);
        if now.saturating_sub(last.checked_at_unix) < interval_secs {
            return;
        }
    }
    std::thread::spawn(move || {
        let req = CheckRequest {
            base_url: base_url_from(&env, None),
            channel: settings.channel,
            force: false,
            current_version: CURRENT_VERSION.to_string(),
            settings: settings.clone(),
            state_path: state,
            now_unix: now,
        };
        // Erros são engolidos de propósito: startup nunca quebra.
        let Ok(check) = check_update(&req) else {
            return;
        };
        if !check.update_available {
            return;
        }
        let latest = check.latest_version.clone().unwrap_or_default();
        if settings.auto_update {
            let update = UpdateRequest {
                base_url: req.base_url.clone(),
                channel: req.channel,
                force: false,
                current_version: req.current_version.clone(),
                settings: settings.clone(),
                target: install_path(&env),
            };
            match run_update(&update) {
                Ok(UpdateOutcome::Updated { version, .. }) => {
                    eprintln!(
                        "[fux] atualizado para {version} em segundo plano; vale no próximo arranque."
                    );
                }
                _ => {
                    eprintln!("[fux] atualização {latest} disponível; rode `fux update`.");
                }
            }
        } else {
            eprintln!("[fux] atualização {latest} disponível; rode `fux update`.");
        }
    });
}

// ---------------------------------------------------------------------
// Despacho dos subcomandos (antes do parser principal da CLI, porque
// `config`/`update`/`check-update`/`generate-manifest` não são uploads)
// ---------------------------------------------------------------------

struct Opts {
    channel: Option<Channel>,
    base_url: Option<String>,
    force: bool,
    dir: Option<String>,
    version: Option<String>,
    published_at: Option<String>,
    rest: Vec<String>,
}

fn parse_opts(args: &[String]) -> UpResult<Opts> {
    let mut opts = Opts {
        channel: None,
        base_url: None,
        force: false,
        dir: None,
        version: None,
        published_at: None,
        rest: Vec::new(),
    };
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let take_value = |_opts: &mut Opts, name: &str, i: &mut usize| -> UpResult<String> {
            let inline = arg.strip_prefix(&format!("{name}=")).map(|v| v.to_string());
            if let Some(v) = inline {
                return Ok(v);
            }
            *i += 1;
            args.get(*i)
                .cloned()
                .ok_or_else(|| format!("flag {name} exige um valor").into())
        };
        match arg.split('=').next().unwrap_or("") {
            "--channel" => {
                let v = take_value(&mut opts, "--channel", &mut i)?;
                opts.channel = Some(Channel::from_str(&v)?);
            }
            "--base-url" => opts.base_url = Some(take_value(&mut opts, "--base-url", &mut i)?),
            "--dir" => opts.dir = Some(take_value(&mut opts, "--dir", &mut i)?),
            "--version" => opts.version = Some(take_value(&mut opts, "--version", &mut i)?),
            "--published-at" => {
                opts.published_at = Some(take_value(&mut opts, "--published-at", &mut i)?)
            }
            "--force" => opts.force = true,
            _ => opts.rest.push(arg.clone()),
        }
        i += 1;
    }
    Ok(opts)
}

fn settings_and_channel(
    opts: &Opts,
    env: &HashMap<String, String>,
) -> UpResult<(UpdateSettings, Channel)> {
    let settings = load_settings(&config_path(env))?;
    let channel = effective_channel(
        opts.channel,
        env.get("FUXICO_CHANNEL").map(String::as_str),
        &settings,
    );
    Ok((settings, channel))
}

/// Executa um dos subcomandos do updater. Devolve o código de saída.
pub fn run_subcommand(name: &str, args: &[String]) -> Result<i32, Box<dyn std::error::Error>> {
    let env = process_env();
    match name {
        "config" => run_config(args, &env),
        "check-update" => {
            let opts = parse_opts(args)?;
            let (settings, channel) = settings_and_channel(&opts, &env)?;
            let check = check_update(&CheckRequest {
                base_url: base_url_from(&env, opts.base_url.as_deref()),
                channel,
                force: opts.force,
                current_version: CURRENT_VERSION.to_string(),
                settings: settings.clone(),
                state_path: state_path(&env),
                now_unix: now_unix(),
            })?;
            if settings.is_pinned() && !opts.force {
                eprintln!("[fux] versão pinada: checagem registrada, update bloqueado pelo pin.");
            }
            match check.latest_version {
                Some(latest) if check.update_available => {
                    println!(
                        "atualização disponível: {} -> {} (canal {})",
                        check.current_version, latest, check.channel
                    );
                }
                Some(latest) => {
                    println!(
                        "sem atualização: atual {} / último do canal {}: {}",
                        check.current_version, check.channel, latest
                    );
                }
                None => println!("sem atualização."),
            }
            Ok(0)
        }
        "update" => {
            let opts = parse_opts(args)?;
            let (settings, channel) = settings_and_channel(&opts, &env)?;
            let outcome = run_update(&UpdateRequest {
                base_url: base_url_from(&env, opts.base_url.as_deref()),
                channel,
                force: opts.force,
                current_version: CURRENT_VERSION.to_string(),
                settings,
                target: install_path(&env),
            })?;
            match outcome {
                UpdateOutcome::Updated { version, backup } => {
                    println!(
                        "fux atualizado para {version} (backup: {})",
                        backup.display()
                    );
                }
                UpdateOutcome::AlreadyCurrent { version } => {
                    println!("fux já está na versão mais recente ({version}).");
                }
            }
            Ok(0)
        }
        "generate-manifest" => {
            let opts = parse_opts(args)?;
            let channel = opts
                .channel
                .ok_or("generate-manifest exige --channel <stable|nightly>")?;
            let version = opts
                .version
                .ok_or("generate-manifest exige --version <versão>")?;
            let dir = opts
                .dir
                .ok_or("generate-manifest exige --dir <diretório>")?;
            let base = base_url_from(&env, opts.base_url.as_deref());
            let published = opts.published_at.unwrap_or_else(rfc3339_now);
            let manifest = build_manifest(channel, &version, Path::new(&dir), &base, &published)?;
            let out = Path::new(&dir).join(format!("{}.json", channel.as_str()));
            std::fs::write(&out, manifest.to_json())?;
            println!("manifesto gerado: {}", out.display());
            Ok(0)
        }
        other => Err(format!("subcomando desconhecido: {other}").into()),
    }
}

fn print_settings(settings: &UpdateSettings) {
    println!("channel = {}", settings.channel.as_str());
    println!("pinned = {}", settings.pinned);
    match &settings.pin {
        Some(pin) => println!("pin = {}", pin),
        None => println!("pin = (nenhum)"),
    }
    println!("auto_check = {}", settings.auto_check);
    println!("check_interval_hours = {}", settings.check_interval_hours);
    println!("auto_update = {}", settings.auto_update);
}

fn parse_bool(raw: &str) -> UpResult<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "sim" | "yes" => Ok(true),
        "false" | "0" | "nao" | "não" | "no" => Ok(false),
        other => Err(format!("valor booleano inválido: {other} (esperado true|false)").into()),
    }
}

fn run_config(
    args: &[String],
    env: &HashMap<String, String>,
) -> Result<i32, Box<dyn std::error::Error>> {
    let path = config_path(env);
    let sub = args.first().map(String::as_str).unwrap_or("show");
    match sub {
        "show" => {
            print_settings(&load_settings(&path)?);
            Ok(0)
        }
        "get" => {
            let settings = load_settings(&path)?;
            match args.get(1).map(String::as_str) {
                None => {
                    print_settings(&settings);
                    Ok(0)
                }
                Some("channel") => {
                    println!("{}", settings.channel.as_str());
                    Ok(0)
                }
                Some("pinned") => {
                    println!("{}", settings.pinned);
                    Ok(0)
                }
                Some("pin") => {
                    println!("{}", settings.pin.as_deref().unwrap_or(""));
                    Ok(0)
                }
                Some("auto_check") => {
                    println!("{}", settings.auto_check);
                    Ok(0)
                }
                Some("check_interval_hours") => {
                    println!("{}", settings.check_interval_hours);
                    Ok(0)
                }
                Some("auto_update") => {
                    println!("{}", settings.auto_update);
                    Ok(0)
                }
                Some(other) => Err(format!("chave desconhecida: {other}").into()),
            }
        }
        "pin" => {
            let version = args
                .get(1)
                .cloned()
                .unwrap_or_else(|| CURRENT_VERSION.to_string());
            set_key(&path, "pin", Some(toml::Value::String(version.clone())))?;
            println!("versão pinada: {version}");
            Ok(0)
        }
        "unpin" => {
            set_key(&path, "pinned", Some(toml::Value::Boolean(false)))?;
            set_key(&path, "pin", None)?;
            println!("pin removido.");
            Ok(0)
        }
        "set-auto-check" => {
            let raw = args.get(1).ok_or("set-auto-check exige <true|false>")?;
            set_key(&path, "auto_check", Some(toml::Value::Boolean(parse_bool(raw)?)))?;
            println!("auto_check = {}", parse_bool(raw)?);
            Ok(0)
        }
        "set-auto-update" => {
            let raw = args.get(1).ok_or("set-auto-update exige <true|false>")?;
            set_key(&path, "auto_update", Some(toml::Value::Boolean(parse_bool(raw)?)))?;
            println!("auto_update = {}", parse_bool(raw)?);
            Ok(0)
        }
        "set-channel" => {
            let raw = args.get(1).ok_or("set-channel exige <stable|nightly>")?;
            let channel = Channel::from_str(raw)?;
            set_key(
                &path,
                "channel",
                Some(toml::Value::String(channel.as_str().to_string())),
            )?;
            println!("channel = {}", channel.as_str());
            Ok(0)
        }
        other => Err(format!(
            "subcomando de config desconhecido: {other} (use show|get|pin|unpin|set-auto-check|set-channel|set-auto-update)"
        )
        .into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn version_ordering() {
        assert_eq!(compare_versions("0.3.0", "0.3.0"), Ordering::Equal);
        assert_eq!(compare_versions("0.3.1", "0.3.0"), Ordering::Greater);
        assert_eq!(compare_versions("0.3.0-dev.5", "0.3.0"), Ordering::Less);
        assert_eq!(
            compare_versions("0.3.0-dev.9", "0.3.0-dev.5"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("0.3.0-dev.137+20261121.bf1f1a6", "0.3.0"),
            Ordering::Less
        );
        assert_eq!(
            compare_versions("9.9.9", "0.3.0-dev.137"),
            Ordering::Greater
        );
        assert_eq!(
            compare_versions("1.0.0+build1", "1.0.0+build2"),
            Ordering::Equal
        );
    }

    #[test]
    fn manifest_parse_rejects_other_project_and_schema() {
        let ok = r#"{"schema_version":1,"project":"fuxico","channel":"stable","version":"1.0.0","published_at":"2026-12-13T18:00:00Z","artifacts":[]}"#;
        assert!(Manifest::parse(ok).is_ok());
        let other = ok.replace("fuxico", "mocambo");
        assert!(Manifest::parse(&other).is_err());
        let schema = ok.replace("\"schema_version\":1", "\"schema_version\":2");
        assert!(Manifest::parse(&schema).is_err());
    }

    #[test]
    fn verify_artifact_checks_size_and_sha() {
        let artifact = Artifact {
            platform: "linux-amd64".to_string(),
            name: "fux-1.0.0-linux-amd64".to_string(),
            url: "fux-1.0.0-linux-amd64".to_string(),
            sha256: sha256_hex(b"abc"),
            size: 3,
        };
        assert!(verify_artifact(b"abc", &artifact).is_ok());
        assert!(verify_artifact(b"abd", &artifact).is_err());
        assert!(verify_artifact(b"ab", &artifact).is_err());
    }

    #[test]
    fn rfc3339_epoch() {
        // now_unix() é o relógio real; só o formato é verificável aqui.
        let s = rfc3339_now();
        assert_eq!(s.len(), 20, "{}", s);
        assert!(s.ends_with('Z'));
    }
}
