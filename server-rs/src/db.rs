//! Acesso ao banco SQLite do Fuxico — o **mesmo** banco do PHP
//! (`server-php/src/Database.php`): mesmo esquema, mesmas consultas das
//! rotas de uploads/downloads. Cada operação abre a conexão, como o PHP
//! abre o PDO a cada pedido, e liga o WAL como ele.

use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Item {
    pub slug: String,
    pub original_name: Option<String>,
    pub tipo: String,
    pub target_url: Option<String>,
    pub file_path: Option<String>,
    pub mime_type: Option<String>,
    pub size: i64,
    pub x_token: String,
    pub is_oneshot: bool,
    pub max_downloads: Option<i64>,
    pub expires_at: Option<i64>,
    pub views: i64,
    pub user_id: Option<String>,
    pub source: String,
}

pub struct NovoItem {
    pub slug: String,
    pub original_name: Option<String>,
    pub tipo: String,
    pub target_url: Option<String>,
    pub file_path: Option<String>,
    pub mime_type: Option<String>,
    pub size: i64,
    pub x_token: String,
    pub is_oneshot: bool,
    pub expires_at: Option<i64>,
    pub user_id: Option<String>,
}

pub struct Usuario {
    pub id: String,
    pub role: String,
}

pub struct Db {
    path: PathBuf,
}

const MIGRATE: &str = "
CREATE TABLE IF NOT EXISTS items (
    id TEXT PRIMARY KEY,
    slug TEXT NOT NULL UNIQUE,
    original_name TEXT,
    type TEXT NOT NULL,
    target_url TEXT,
    file_path TEXT,
    mime_type TEXT,
    size INTEGER DEFAULT 0,
    x_token TEXT NOT NULL,
    is_oneshot INTEGER DEFAULT 0,
    max_downloads INTEGER NULL,
    hash TEXT NULL,
    expires_at INTEGER NULL,
    created_at INTEGER NOT NULL,
    views INTEGER DEFAULT 0,
    user_id TEXT NULL,
    source TEXT NOT NULL DEFAULT 'native',
    mocambo_meta TEXT NULL,
    data TEXT NULL
);
CREATE INDEX IF NOT EXISTS idx_items_slug ON items(slug);
CREATE INDEX IF NOT EXISTS idx_items_expires ON items(expires_at);
CREATE INDEX IF NOT EXISTS idx_items_type ON items(type);
CREATE INDEX IF NOT EXISTS idx_items_created ON items(created_at);
CREATE TABLE IF NOT EXISTS users (
    id TEXT PRIMARY KEY,
    username TEXT NOT NULL UNIQUE,
    token TEXT NOT NULL UNIQUE,
    role TEXT NOT NULL DEFAULT 'member',
    created_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_users_token ON users(token);
CREATE INDEX IF NOT EXISTS idx_users_username ON users(username);
CREATE INDEX IF NOT EXISTS idx_items_user_id ON items(user_id);
CREATE INDEX IF NOT EXISTS idx_items_source ON items(source);
";

const COLUNAS: &str = "slug, original_name, type, target_url, file_path, mime_type, size, \
     x_token, is_oneshot, max_downloads, expires_at, views, user_id, source";

fn linha_item(row: &rusqlite::Row) -> rusqlite::Result<Item> {
    Ok(Item {
        slug: row.get(0)?,
        original_name: row.get(1)?,
        tipo: row.get(2)?,
        target_url: row.get(3)?,
        file_path: row.get(4)?,
        mime_type: row.get(5)?,
        size: row.get(6)?,
        x_token: row.get(7)?,
        is_oneshot: row.get::<_, i64>(8)? != 0,
        max_downloads: row.get(9)?,
        expires_at: row.get(10)?,
        views: row.get(11)?,
        user_id: row.get(12)?,
        source: row
            .get::<_, Option<String>>(13)?
            .unwrap_or_else(|| "native".into()),
    })
}

impl Db {
    pub fn new(path: PathBuf) -> Self {
        Db { path }
    }

    fn conn(&self) -> Option<Connection> {
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let c = Connection::open(&self.path).ok()?;
        let _ = c.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;");
        let _ = c.execute_batch(MIGRATE);
        Some(c)
    }

    pub fn find_by_slug(&self, slug: &str) -> Option<Item> {
        let c = self.conn()?;
        c.query_row(
            &format!("SELECT {COLUNAS} FROM items WHERE slug = ?1 LIMIT 1"),
            params![slug],
            linha_item,
        )
        .optional()
        .ok()?
    }

    /// `Database::isSlugTaken` — reservados contam como ocupados.
    pub fn slug_taken(&self, slug: &str) -> bool {
        const RESERVADOS: [&str; 6] = [
            "api",
            "list",
            "painel",
            "index.php",
            "favicon.ico",
            "robots.txt",
        ];
        if RESERVADOS.contains(&slug.to_lowercase().as_str()) {
            return true;
        }
        self.find_by_slug(slug).is_some()
    }

    pub fn create_item(&self, n: &NovoItem, id: &str, created_at: i64) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "INSERT INTO items (id, slug, original_name, type, target_url, file_path, \
             mime_type, size, x_token, is_oneshot, max_downloads, hash, expires_at, \
             created_at, views, user_id, source, mocambo_meta, data) VALUES \
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, NULL, ?11, ?12, 0, ?13, \
             'native', NULL, NULL)",
            params![
                id,
                n.slug,
                n.original_name,
                n.tipo,
                n.target_url,
                n.file_path,
                n.mime_type,
                n.size,
                n.x_token,
                n.is_oneshot as i64,
                n.expires_at,
                created_at,
                n.user_id
            ],
        )
        .is_ok()
    }

    pub fn delete_by_slug(&self, slug: &str) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute("DELETE FROM items WHERE slug = ?1", params![slug])
            .is_ok()
    }

    pub fn update_expires(&self, slug: &str, expires_at: Option<i64>) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "UPDATE items SET expires_at = ?1 WHERE slug = ?2",
            params![expires_at, slug],
        )
        .is_ok()
    }

    pub fn increment_views(&self, slug: &str) {
        if let Some(c) = self.conn() {
            let _ = c.execute(
                "UPDATE items SET views = views + 1 WHERE slug = ?1",
                params![slug],
            );
        }
    }

    pub fn expired_items(&self, now: i64) -> Vec<Item> {
        let Some(c) = self.conn() else { return vec![] };
        let Ok(mut stmt) = c.prepare(&format!(
            "SELECT {COLUNAS} FROM items WHERE expires_at IS NOT NULL AND expires_at <= ?1"
        )) else {
            return vec![];
        };
        let Ok(rows) = stmt.query_map(params![now], linha_item) else {
            return vec![];
        };
        rows.filter_map(|r| r.ok()).collect()
    }

    pub fn find_user_by_token(&self, token: &str) -> Option<Usuario> {
        let c = self.conn()?;
        c.query_row(
            "SELECT id, role FROM users WHERE token = ?1 LIMIT 1",
            params![token.trim()],
            |row| {
                Ok(Usuario {
                    id: row.get(0)?,
                    role: row.get(1)?,
                })
            },
        )
        .optional()
        .ok()?
    }

    /// `Database::listItems(500, 0, null, 'file', $filtro)` — a ordem e os
    /// campos do `handleList` do PHP.
    pub fn list_files(&self, user_filter: Option<&str>) -> Vec<Item> {
        let Some(c) = self.conn() else { return vec![] };
        let sql = format!(
            "SELECT {COLUNAS} FROM items WHERE type = 'file' \
             AND (?1 IS NULL OR user_id = ?1) ORDER BY created_at DESC LIMIT 500 OFFSET 0"
        );
        let Ok(mut stmt) = c.prepare(&sql) else {
            return vec![];
        };
        let Ok(rows) = stmt.query_map(params![user_filter], linha_item) else {
            return vec![];
        };
        rows.filter_map(|r| r.ok()).collect()
    }
}
