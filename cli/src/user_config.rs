//! Configuração da usuária em conformidade OpenDesktop/XDG (#49).
//!
//! - Config: `$XDG_CONFIG_HOME/fux/config.toml`
//!   (fallback `~/.config/fux/config.toml`) — o mesmo arquivo unificado
//!   que a CLI já usa para `server`/`token`/`dialect`; as chaves do
//!   updater moram nele e a gravação preserva as demais chaves.
//! - Estado da checagem de atualização:
//!   `$XDG_STATE_HOME/fux/update_check.json`
//!   (fallback `~/.local/state/fux/update_check.json`)
//!
//! Contrato em `docs/specs/49-updater-opendesktop-xdg.md`, no padrão
//! do mocambo#12 adaptado ao binário `fux`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Channel {
    #[default]
    Stable,
    Nightly,
}

impl Channel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Stable => "stable",
            Channel::Nightly => "nightly",
        }
    }
}

impl FromStr for Channel {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "stable" => Ok(Channel::Stable),
            "nightly" => Ok(Channel::Nightly),
            other => Err(format!("canal inválido: {other} (esperado stable|nightly)")),
        }
    }
}

/// Chaves do updater dentro do `config.toml` unificado da CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateSettings {
    pub channel: Channel,
    pub pinned: bool,
    pub pin: Option<String>,
    pub auto_check: bool,
    pub check_interval_hours: u64,
    /// Desligado por padrão (#49): atualizar sozinho é opt-in.
    pub auto_update: bool,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            channel: Channel::Stable,
            pinned: false,
            pin: None,
            auto_check: true,
            check_interval_hours: 24,
            auto_update: false,
        }
    }
}

impl UpdateSettings {
    pub fn is_pinned(&self) -> bool {
        self.pinned || self.pin.is_some()
    }

    /// Pin bloqueia update e silencia alerta, salvo `--force` (#49).
    pub fn updates_blocked(&self, force: bool) -> bool {
        self.is_pinned() && !force
    }
}

/// Lê a tabela TOML inteira do arquivo de configuração.
/// Arquivo ausente = tabela vazia. Inválido = erro, sem sobrescrever.
pub fn load_table(path: &Path) -> Result<toml::Table, Box<dyn std::error::Error>> {
    match std::fs::read_to_string(path) {
        Ok(raw) => Ok(raw.parse::<toml::Table>()?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(toml::Table::new()),
        Err(e) => Err(Box::new(e)),
    }
}

/// Gravação atômica: temporário no mesmo diretório + rename.
pub fn save_table(path: &Path, table: &toml::Table) -> Result<(), Box<dyn std::error::Error>> {
    let dir = path.parent().ok_or("caminho de config sem diretório pai")?;
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(".config.toml.tmp");
    std::fs::write(&tmp, toml::to_string_pretty(table)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Extrai as chaves do updater da tabela; chaves com tipo errado são
/// erro explícito (nada de ignorar config quebrada em silêncio).
pub fn settings_from_table(
    table: &toml::Table,
) -> Result<UpdateSettings, Box<dyn std::error::Error>> {
    let mut settings = UpdateSettings::default();
    if let Some(value) = table.get("channel") {
        let raw = value
            .as_str()
            .ok_or("chave `channel` deve ser string (stable|nightly)")?;
        settings.channel = Channel::from_str(raw)?;
    }
    if let Some(value) = table.get("pinned") {
        settings.pinned = value.as_bool().ok_or("chave `pinned` deve ser booleana")?;
    }
    if let Some(value) = table.get("pin") {
        settings.pin = Some(
            value
                .as_str()
                .ok_or("chave `pin` deve ser string com a versão")?
                .to_string(),
        );
    }
    if let Some(value) = table.get("auto_check") {
        settings.auto_check = value
            .as_bool()
            .ok_or("chave `auto_check` deve ser booleana")?;
    }
    if let Some(value) = table.get("check_interval_hours") {
        let hours = value
            .as_integer()
            .ok_or("chave `check_interval_hours` deve ser inteira")?;
        settings.check_interval_hours =
            u64::try_from(hours).map_err(|_| "chave `check_interval_hours` deve ser >= 0")?;
    }
    if let Some(value) = table.get("auto_update") {
        settings.auto_update = value
            .as_bool()
            .ok_or("chave `auto_update` deve ser booleana")?;
    }
    Ok(settings)
}

pub fn load_settings(path: &Path) -> Result<UpdateSettings, Box<dyn std::error::Error>> {
    settings_from_table(&load_table(path)?)
}

/// Define uma chave do updater preservando todas as outras chaves do
/// arquivo (server/token/dialect etc.). `None` remove a chave.
pub fn set_key(
    path: &Path,
    key: &str,
    value: Option<toml::Value>,
) -> Result<(), Box<dyn std::error::Error>> {
    let mut table = load_table(path)?;
    match value {
        Some(v) => {
            table.insert(key.to_string(), v);
        }
        None => {
            table.remove(key);
        }
    }
    save_table(path, &table)
}

/// Precedência do canal: flag > env `FUXICO_CHANNEL` > config > stable.
pub fn effective_channel(
    flag: Option<Channel>,
    env_value: Option<&str>,
    settings: &UpdateSettings,
) -> Channel {
    if let Some(channel) = flag {
        return channel;
    }
    if let Some(raw) = env_value
        && let Ok(channel) = Channel::from_str(raw)
    {
        return channel;
    }
    settings.channel
}

fn xdg_base(env: &HashMap<String, String>, var: &str, fallback_rel: &str) -> PathBuf {
    // Pela especificação XDG, caminho relativo deve ser ignorado.
    if let Some(raw) = env.get(var) {
        let path = PathBuf::from(raw.trim());
        if path.is_absolute() {
            return path;
        }
    }
    let home = env.get("HOME").map(String::as_str).unwrap_or("");
    PathBuf::from(home).join(fallback_rel)
}

pub fn config_path(env: &HashMap<String, String>) -> PathBuf {
    xdg_base(env, "XDG_CONFIG_HOME", ".config")
        .join("fux")
        .join("config.toml")
}

pub fn state_path(env: &HashMap<String, String>) -> PathBuf {
    xdg_base(env, "XDG_STATE_HOME", ".local/state")
        .join("fux")
        .join("update_check.json")
}

/// Ambiente real do processo, para a CLI.
pub fn process_env() -> HashMap<String, String> {
    std::env::vars().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_with(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn xdg_paths_use_env_when_absolute() {
        let env = env_with(&[
            ("HOME", "/home/fulana"),
            ("XDG_CONFIG_HOME", "/tmp/cfg"),
            ("XDG_STATE_HOME", "/tmp/state"),
        ]);
        assert_eq!(config_path(&env), PathBuf::from("/tmp/cfg/fux/config.toml"));
        assert_eq!(
            state_path(&env),
            PathBuf::from("/tmp/state/fux/update_check.json")
        );
    }

    #[test]
    fn xdg_paths_fallback_and_relative_ignored() {
        let env = env_with(&[("HOME", "/home/fulana"), ("XDG_CONFIG_HOME", "relativo")]);
        assert_eq!(
            config_path(&env),
            PathBuf::from("/home/fulana/.config/fux/config.toml")
        );
        assert_eq!(
            state_path(&env),
            PathBuf::from("/home/fulana/.local/state/fux/update_check.json")
        );
    }

    #[test]
    fn channel_precedence_flag_env_config() {
        let settings = UpdateSettings {
            channel: Channel::Nightly,
            ..UpdateSettings::default()
        };
        assert_eq!(
            effective_channel(Some(Channel::Stable), Some("nightly"), &settings),
            Channel::Stable
        );
        assert_eq!(
            effective_channel(None, Some("nightly"), &UpdateSettings::default()),
            Channel::Nightly
        );
        assert_eq!(effective_channel(None, None, &settings), Channel::Nightly);
        assert_eq!(
            effective_channel(None, Some("bogus"), &UpdateSettings::default()),
            Channel::Stable
        );
    }

    #[test]
    fn settings_parse_and_pin_predicate() {
        let table: toml::Table = "channel = \"nightly\"\npin = \"1.2.3\"\nauto_update = true\n"
            .parse()
            .unwrap();
        let settings = settings_from_table(&table).unwrap();
        assert_eq!(settings.channel, Channel::Nightly);
        assert!(settings.is_pinned());
        assert!(settings.updates_blocked(false));
        assert!(!settings.updates_blocked(true));
        assert!(settings.auto_update);
        assert!(settings.auto_check);
        assert_eq!(settings.check_interval_hours, 24);
    }

    #[test]
    fn settings_reject_wrong_types() {
        let table: toml::Table = "channel = 42\n".parse().unwrap();
        assert!(settings_from_table(&table).is_err());
        let table: toml::Table = "channel = \"beta\"\n".parse().unwrap();
        assert!(settings_from_table(&table).is_err());
    }
}
