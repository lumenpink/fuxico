//! Acesso ao banco SQLite do Fuxico — o **mesmo** banco do PHP
//! (`server-php/src/Database.php`): mesmo esquema, mesmas consultas das
//! rotas de uploads/downloads. Cada operação abre a conexão, como o PHP
//! abre o PDO a cada pedido, e liga o WAL como ele.

use rusqlite::{params, Connection, OptionalExtension};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct Item {
    pub id: String,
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
    pub hash: Option<String>,
    pub expires_at: Option<i64>,
    pub created_at: i64,
    pub views: i64,
    pub user_id: Option<String>,
    pub source: String,
    pub mocambo_meta: Option<String>,
    pub data: Option<String>,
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
    /// A coluna `data` (JSON) — o `{"theme":...}` dos docs (#79);
    /// `None` grava NULL, como o `createItem` do PHP sem `$itemData`.
    pub data: Option<String>,
}

pub struct Usuario {
    pub id: String,
    pub username: String,
    pub role: String,
}

/// Linha completa da tabela `users` (com a ficha), como o PHP devolve
/// nas APIs de gestão.
pub struct UsuarioCompleto {
    pub id: String,
    pub username: String,
    pub token: String,
    pub role: String,
    pub created_at: i64,
    /// Só preenchido na listagem (`COUNT(items.id)` da junção).
    pub items_count: i64,
}

/// Filtros das listagens do dashboard (`listItems`/`countItems`/
/// `getItemsForBulkDelete` do PHP, que partilham as regras). As datas
/// já chegam convertidas para carimbos (a conversão `strtotime` é do
/// chamador).
#[derive(Default, Clone)]
pub struct FiltroItens {
    pub search: Option<String>,
    pub tipo: Option<String>,
    pub user_id: Option<String>,
    pub date_from: Option<i64>,
    pub date_to: Option<i64>,
}

/// Valor de parâmetro para `updateItemParameters`.
pub enum ParamVal {
    Nulo,
    Inteiro(i64),
    Texto(String),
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

const COLUNAS: &str = "id, slug, original_name, type, target_url, file_path, mime_type, size, \
     x_token, is_oneshot, max_downloads, hash, expires_at, created_at, views, user_id, source, \
     mocambo_meta, data";

fn linha_item(row: &rusqlite::Row) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        slug: row.get(1)?,
        original_name: row.get(2)?,
        tipo: row.get(3)?,
        target_url: row.get(4)?,
        file_path: row.get(5)?,
        mime_type: row.get(6)?,
        size: row.get(7)?,
        x_token: row.get(8)?,
        is_oneshot: row.get::<_, i64>(9)? != 0,
        max_downloads: row.get(10)?,
        hash: row.get(11)?,
        expires_at: row.get(12)?,
        created_at: row.get(13)?,
        views: row.get(14)?,
        user_id: row.get(15)?,
        source: row
            .get::<_, Option<String>>(16)?
            .unwrap_or_else(|| "native".into()),
        mocambo_meta: row.get(17)?,
        data: row.get(18)?,
    })
}

fn linha_usuario(row: &rusqlite::Row) -> rusqlite::Result<UsuarioCompleto> {
    Ok(UsuarioCompleto {
        id: row.get(0)?,
        username: row.get(1)?,
        token: row.get(2)?,
        role: row.get(3)?,
        created_at: row.get(4)?,
        items_count: row.get(5)?,
    })
}

const COLUNAS_USUARIO: &str = "id, username, token, role, created_at, 0";

/// Monta o `WHERE` partilhado das listagens do dashboard, com as
/// regras do PHP: busca por LIKE nos três campos de texto, tipo só da
/// lista fechada, usuária `none`/`anonymous` vira `IS NULL`, datas já
/// convertidas. Devolve o SQL e os valores por ordem.
fn onde_filtro(f: &FiltroItens, prefixo: &str) -> (String, Vec<rusqlite::types::Value>) {
    use rusqlite::types::Value;
    let mut sql = String::new();
    let mut vals: Vec<Value> = Vec::new();
    if let Some(s) = &f.search {
        if !s.trim().is_empty() {
            sql.push_str(&format!(
                " AND ({p}slug LIKE ? OR {p}original_name LIKE ? OR {p}target_url LIKE ?)",
                p = prefixo
            ));
            let padrao = format!("%{}%", s.trim());
            vals.push(Value::Text(padrao.clone()));
            vals.push(Value::Text(padrao.clone()));
            vals.push(Value::Text(padrao));
        }
    }
    if let Some(t) = &f.tipo {
        if ["file", "url", "doc", "gist", "git"].contains(&t.as_str()) {
            sql.push_str(&format!(" AND {}type = ?", prefixo));
            vals.push(Value::Text(t.clone()));
        }
    }
    match &f.user_id {
        Some(u) if u == "none" || u == "anonymous" => {
            sql.push_str(&format!(" AND {}user_id IS NULL", prefixo));
        }
        Some(u) if !u.trim().is_empty() => {
            sql.push_str(&format!(" AND {}user_id = ?", prefixo));
            vals.push(Value::Text(u.clone()));
        }
        _ => {}
    }
    if let Some(d) = f.date_from {
        sql.push_str(&format!(" AND {}created_at >= ?", prefixo));
        vals.push(Value::Integer(d));
    }
    if let Some(d) = f.date_to {
        sql.push_str(&format!(" AND {}created_at <= ?", prefixo));
        vals.push(Value::Integer(d));
    }
    (sql, vals)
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
    /// Os do PHP (`api`, `list`, `painel`, `index.php`,
    /// `favicon.ico`, `robots.txt`) mais os fixos do #107 (`fux`,
    /// `page`): nomes da casa fora do espaço de ids de arquivo,
    /// com qualquer opção ligada ou não.
    pub fn slug_taken(&self, slug: &str) -> bool {
        const RESERVADOS: [&str; 8] = [
            "api",
            "list",
            "painel",
            "index.php",
            "favicon.ico",
            "robots.txt",
            "fux",
            "page",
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
             'native', NULL, ?14)",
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
                n.user_id,
                n.data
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
            "SELECT id, username, role FROM users WHERE token = ?1 LIMIT 1",
            params![token.trim()],
            |row| {
                Ok(Usuario {
                    id: row.get(0)?,
                    username: row.get(1)?,
                    role: row.get(2)?,
                })
            },
        )
        .optional()
        .ok()?
    }

    pub fn find_user_by_id(&self, id: &str) -> Option<UsuarioCompleto> {
        let c = self.conn()?;
        c.query_row(
            &format!("SELECT {COLUNAS_USUARIO} FROM users WHERE id = ?1 LIMIT 1"),
            params![id],
            linha_usuario,
        )
        .optional()
        .ok()?
    }

    /// `Database::findUserByUsername` — `COLLATE NOCASE`, com trim.
    pub fn find_user_by_username(&self, username: &str) -> Option<UsuarioCompleto> {
        let c = self.conn()?;
        c.query_row(
            &format!(
                "SELECT {COLUNAS_USUARIO} FROM users WHERE username = ?1 COLLATE NOCASE LIMIT 1"
            ),
            params![username.trim()],
            linha_usuario,
        )
        .optional()
        .ok()?
    }

    /// `Database::listUsers` — com a contagem de itens da junção.
    pub fn list_users(&self) -> Vec<UsuarioCompleto> {
        let Some(c) = self.conn() else { return vec![] };
        let Ok(mut stmt) = c.prepare(
            "SELECT users.id, users.username, users.token, users.role, users.created_at, \
             COUNT(items.id) as items_count FROM users \
             LEFT JOIN items ON users.id = items.user_id \
             GROUP BY users.id ORDER BY users.created_at ASC",
        ) else {
            return vec![];
        };
        let Ok(rows) = stmt.query_map([], linha_usuario) else {
            return vec![];
        };
        rows.filter_map(|r| r.ok()).collect()
    }

    pub fn create_user(&self, u: &UsuarioCompleto) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "INSERT INTO users (id, username, token, role, created_at) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                u.id,
                u.username.trim(),
                u.token.trim(),
                u.role,
                u.created_at
            ],
        )
        .is_ok()
    }

    /// `Database::deleteUser` — os itens da usuária ficam sem dona
    /// antes de a linha sair.
    pub fn delete_user(&self, id: &str) -> bool {
        let Some(c) = self.conn() else { return false };
        let _ = c.execute(
            "UPDATE items SET user_id = NULL WHERE user_id = ?1",
            params![id],
        );
        c.execute("DELETE FROM users WHERE id = ?1", params![id])
            .is_ok()
    }

    pub fn update_user_token(&self, id: &str, novo_token: &str) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "UPDATE users SET token = ?1 WHERE id = ?2",
            params![novo_token.trim(), id],
        )
        .is_ok()
    }

    /// `Database::getStats` — os oito totais, na ordem do PHP.
    pub fn stats(&self, user_filter: Option<&str>) -> [i64; 8] {
        let Some(c) = self.conn() else { return [0; 8] };
        let sql = "SELECT COUNT(*) as total_items, \
             SUM(CASE WHEN type = 'file' THEN 1 ELSE 0 END) as total_files, \
             SUM(CASE WHEN type = 'url' THEN 1 ELSE 0 END) as total_urls, \
             SUM(CASE WHEN type = 'doc' THEN 1 ELSE 0 END) as total_docs, \
             SUM(CASE WHEN type = 'gist' THEN 1 ELSE 0 END) as total_gists, \
             SUM(CASE WHEN type = 'git' THEN 1 ELSE 0 END) as total_gits, \
             SUM(size) as total_bytes, SUM(views) as total_views FROM items";
        let linha = |row: &rusqlite::Row| -> rusqlite::Result<[i64; 8]> {
            Ok([
                row.get::<_, Option<i64>>(0)?.unwrap_or(0),
                row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                row.get::<_, Option<i64>>(2)?.unwrap_or(0),
                row.get::<_, Option<i64>>(3)?.unwrap_or(0),
                row.get::<_, Option<i64>>(4)?.unwrap_or(0),
                row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                row.get::<_, Option<i64>>(6)?.unwrap_or(0),
                row.get::<_, Option<i64>>(7)?.unwrap_or(0),
            ])
        };
        let res = match user_filter {
            Some(u) if !u.trim().is_empty() => {
                c.query_row(&format!("{sql} WHERE user_id = ?1"), params![u], linha)
            }
            _ => c.query_row(sql, [], linha),
        };
        res.unwrap_or([0; 8])
    }

    /// `Database::listItems` — com o `author` da junção com `users`.
    pub fn list_items_filtro(
        &self,
        f: &FiltroItens,
        limit: i64,
        offset: i64,
    ) -> Vec<(Item, Option<String>)> {
        let Some(c) = self.conn() else { return vec![] };
        let (onde, vals) = onde_filtro(f, "items.");
        let sql = format!(
            "SELECT items.id, items.slug, items.original_name, items.type, items.target_url, \
             items.file_path, items.mime_type, items.size, items.x_token, items.is_oneshot, \
             items.max_downloads, items.hash, items.expires_at, items.created_at, items.views, \
             items.user_id, items.source, items.mocambo_meta, items.data, users.username as author \
             FROM items LEFT JOIN users ON items.user_id = users.id WHERE 1=1{onde} \
             ORDER BY items.created_at DESC LIMIT ? OFFSET ?"
        );
        let Ok(mut stmt) = c.prepare(&sql) else {
            return vec![];
        };
        let mut todos: Vec<rusqlite::types::Value> = vals;
        todos.push(rusqlite::types::Value::Integer(limit));
        todos.push(rusqlite::types::Value::Integer(offset));
        let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(todos.iter()), |row| {
            let item = linha_item(row)?;
            let author: Option<String> = row.get(19)?;
            Ok((item, author))
        }) else {
            return vec![];
        };
        rows.filter_map(|r| r.ok()).collect()
    }

    /// `Database::countItems`.
    pub fn count_items_filtro(&self, f: &FiltroItens) -> i64 {
        let Some(c) = self.conn() else { return 0 };
        let (onde, vals) = onde_filtro(f, "");
        let sql = format!("SELECT COUNT(*) FROM items WHERE 1=1{onde}");
        c.query_row(&sql, rusqlite::params_from_iter(vals.iter()), |row| {
            row.get::<_, i64>(0)
        })
        .unwrap_or(0)
    }

    /// `Database::getItemsForBulkDelete` — os itens que o filtro
    /// alcança, sem ordem garantida (como no PHP).
    pub fn bulk_candidatos(&self, f: &FiltroItens) -> Vec<Item> {
        let Some(c) = self.conn() else { return vec![] };
        let (onde, vals) = onde_filtro(f, "");
        let sql = format!("SELECT {COLUNAS} FROM items WHERE 1=1{onde}");
        let Ok(mut stmt) = c.prepare(&sql) else {
            return vec![];
        };
        let Ok(rows) = stmt.query_map(rusqlite::params_from_iter(vals.iter()), linha_item) else {
            return vec![];
        };
        rows.filter_map(|r| r.ok()).collect()
    }

    /// `Database::deleteItemsByIds` — devolve quantas linhas saíram.
    pub fn delete_items_by_ids(&self, ids: &[String]) -> i64 {
        if ids.is_empty() {
            return 0;
        }
        let Some(c) = self.conn() else { return 0 };
        let marcas = vec!["?"; ids.len()].join(",");
        let sql = format!("DELETE FROM items WHERE id IN ({marcas})");
        let vals: Vec<rusqlite::types::Value> = ids
            .iter()
            .map(|i| rusqlite::types::Value::Text(i.clone()))
            .collect();
        c.execute(&sql, rusqlite::params_from_iter(vals.iter()))
            .unwrap_or(0) as i64
    }

    /// `Database::updateItemParameters` — só as colunas da lista
    /// fechada do PHP entram.
    pub fn update_item_params(&self, slug: &str, params_list: &[(&str, ParamVal)]) -> bool {
        const PERMITIDAS: [&str; 8] = [
            "expires_at",
            "max_downloads",
            "is_oneshot",
            "original_name",
            "target_url",
            "hash",
            "mime_type",
            "data",
        ];
        let sets: Vec<(&str, &ParamVal)> = params_list
            .iter()
            .filter(|(k, _)| PERMITIDAS.contains(k))
            .map(|(k, v)| (*k, v))
            .collect();
        if sets.is_empty() {
            return false;
        }
        let Some(c) = self.conn() else { return false };
        let clausulas: Vec<String> = sets.iter().map(|(k, _)| format!("{k} = ?")).collect();
        let sql = format!("UPDATE items SET {} WHERE slug = ?", clausulas.join(", "));
        let mut vals: Vec<rusqlite::types::Value> = sets
            .iter()
            .map(|(_, v)| match v {
                ParamVal::Nulo => rusqlite::types::Value::Null,
                ParamVal::Inteiro(n) => rusqlite::types::Value::Integer(*n),
                ParamVal::Texto(s) => rusqlite::types::Value::Text(s.clone()),
            })
            .collect();
        vals.push(rusqlite::types::Value::Text(slug.to_string()));
        c.execute(&sql, rusqlite::params_from_iter(vals.iter()))
            .is_ok()
    }

    pub fn update_type(&self, slug: &str, tipo: &str) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "UPDATE items SET type = ?1 WHERE slug = ?2",
            params![tipo, slug],
        )
        .is_ok()
    }

    pub fn update_content_size(&self, slug: &str, size: i64) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "UPDATE items SET size = ?1 WHERE slug = ?2",
            params![size, slug],
        )
        .is_ok()
    }

    /// Criação de item da integração Mocambo (#78): `source` mocambo,
    /// meta e `data` gravados, sem arquivo local.
    #[allow(clippy::too_many_arguments)]
    pub fn create_item_mocambo(
        &self,
        id: &str,
        slug: &str,
        original_name: &str,
        mime_type: &str,
        size: i64,
        x_token: &str,
        expires_at: Option<i64>,
        created_at: i64,
        tipo: &str,
        mocambo_meta: &str,
        data: Option<&str>,
    ) -> bool {
        let Some(c) = self.conn() else { return false };
        c.execute(
            "INSERT INTO items (id, slug, original_name, type, target_url, file_path, \
             mime_type, size, x_token, is_oneshot, max_downloads, hash, expires_at, \
             created_at, views, user_id, source, mocambo_meta, data) VALUES \
             (?1, ?2, ?3, ?4, NULL, NULL, ?5, ?6, ?7, 0, NULL, NULL, ?8, ?9, 0, \
             'mocambo', 'mocambo', ?10, ?11)",
            params![
                id,
                slug,
                original_name,
                tipo,
                mime_type,
                size,
                x_token,
                expires_at,
                created_at,
                mocambo_meta,
                data
            ],
        )
        .is_ok()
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
