//! Porto do `GitBackend` e do `RepoRenderer` do PHP (fatia #81):
//! repositórios bare servidos pelo protocolo HTTP smart do git,
//! chamando o processo `git` como o PHP faz com `shell_exec` e
//! `popen` — nada de `git http-backend` (mudaria os cabeçalhos e
//! o push-to-create) nem de biblioteca git pura (o protocolo do
//! PHP é o processo). O anúncio `info/refs` monta a pkt-line
//! inicial à mão e concatena a saída do `git <serviço>
//! --stateless-rpc --advertise-refs`; o RPC alimenta o processo
//! com o corpo do pedido (com inflate quando o cliente manda
//! `Content-Encoding: gzip`, janela zlib 15+32 do PHP: o `flate2`
//! com backend puro `zlib-rs` detecta gzip pelo magic e zlib pelo
//! cabeçalho, como a janela 47 do PHP).
//!
//! A página do repositório reproduz o `RepoRenderer::render`
//! byte a byte: o molde vem de `assets/pagina_repo.html`
//! (capturado da saída do PHP com valores-sentinela), os estilos
//! de `assets/repo_estilos.css` (o nowdoc do `getStyles`) e os
//! fragmentos (vazio, README, arquivos, commits) seguem a
//! geometria exata dos heredocs do PHP.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::markdown::{self, OpcoesMarkdown};
use crate::proto;

const ESTILOS_REPO: &str = include_str!("../assets/repo_estilos.css");
const PAGINA_REPO: &str = include_str!("../assets/pagina_repo.html");

/// Um commit do `git log` do PHP: hash curto, autor, data curta e
/// assunto — a linha partida em 4 pelo `explode('|', $linha, 4)`.
pub struct CommitRepo {
    pub hash: String,
    pub autor: String,
    pub data: String,
    pub mensagem: String,
}

/// Um arquivo do `git ls-tree -r -l HEAD`: caminho e tamanho em
/// bytes (`-` do git vira 0, como no PHP).
pub struct ArquivoRepo {
    pub nome: String,
    pub tamanho: i64,
}

/// `GitBackend::getRepoMetadata` do PHP.
pub struct MetadadosRepo {
    pub tem_commits: bool,
    pub branch_padrao: String,
    pub total_commits: i64,
    pub commits: Vec<CommitRepo>,
    pub arquivos: Vec<ArquivoRepo>,
    pub readme_conteudo: Option<String>,
    pub readme_nome: Option<String>,
    pub tamanho: i64,
}

impl MetadadosRepo {
    /// O array inicial do `getRepoMetadata`: sem commits, branch
    /// `main`, tudo vazio.
    pub fn vazio() -> Self {
        MetadadosRepo {
            tem_commits: false,
            branch_padrao: "main".into(),
            total_commits: 0,
            commits: Vec::new(),
            arquivos: Vec::new(),
            readme_conteudo: None,
            readme_nome: None,
            tamanho: 0,
        }
    }
}

/// Opções do `RepoRenderer::render` do PHP.
pub struct OpcoesRepo {
    pub titulo: Option<String>,
    pub slug: Option<String>,
    pub tema_padrao: Option<String>,
    pub criado_em: Option<i64>,
    pub base_url: Option<String>,
}

fn agora() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn texto_bytes(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Saída padrão de um `git -C <repo> ...` em texto, com o stderr
/// descartado — o `shell_exec("... 2>/dev/null")` do PHP. Processo
/// que não roda ou não produz saída devolve texto vazio (o PHP
/// trata `null` e `''` da mesma forma nestes pontos).
fn git_texto(repo: &Path, args: &[&str]) -> String {
    match Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stderr(Stdio::null())
        .output()
    {
        Ok(o) => texto_bytes(&o.stdout),
        Err(_) => String::new(),
    }
}

/// Saída padrão em bytes de um `git -C <repo> ...`; `None` quando
/// a saída é vazia — o `shell_exec(...) === null` do PHP (arquivo
/// ausente ou vazio no `git show`, repo sem commits no
/// `git archive`).
fn git_bytes(repo: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let o = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if o.stdout.is_empty() {
        None
    } else {
        Some(o.stdout)
    }
}

fn git_ok(args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// `Storage::initBareRepo` do PHP: pasta existente basta; senão
/// cria (0755 recursivo), `git init --bare`, HEAD simbólico pra
/// `main` e as duas configs do protocolo HTTP.
pub fn init_bare_repo(repo: &Path) -> bool {
    if repo.is_dir() {
        return true;
    }
    if std::fs::create_dir_all(repo).is_err() {
        return false;
    }
    let caminho = repo.to_string_lossy().into_owned();
    if !git_ok(&["init", "--bare", &caminho]) {
        return false;
    }
    let _ = git_ok(&["-C", &caminho, "symbolic-ref", "HEAD", "refs/heads/main"]);
    let _ = git_ok(&["-C", &caminho, "config", "http.receivepack", "true"]);
    let _ = git_ok(&[
        "-C",
        &caminho,
        "config",
        "uploadpack.allowAnySHA1InWant",
        "true",
    ]);
    true
}

/// A linha do `ls-tree -r -l` casada com a regex do PHP
/// (`/^\d+\s+(\w+)\s+[a-f0-9]+\s+(\d+|-)\t(.+)$/`): devolve
/// (tamanho, caminho); tamanho `-` vira 0.
fn analisar_linha_arvore(linha: &str) -> Option<(i64, String)> {
    let b = linha.as_bytes();
    let mut i = 0;
    let anda = |b: &[u8], mut i: usize, ok: fn(u8) -> bool| -> (usize, usize) {
        let ini = i;
        while i < b.len() && ok(b[i]) {
            i += 1;
        }
        (ini, i)
    };
    // \d+
    let (ini, fim) = anda(b, i, |c| c.is_ascii_digit());
    if fim == ini {
        return None;
    }
    i = fim;
    // \s+
    let (ini, fim) = anda(b, i, |c| c == b' ' || c == b'\t');
    if fim == ini {
        return None;
    }
    i = fim;
    // (\w+)
    let (ini, fim) = anda(b, i, |c| c.is_ascii_alphanumeric() || c == b'_');
    if fim == ini {
        return None;
    }
    i = fim;
    // \s+
    let (ini, fim) = anda(b, i, |c| c == b' ' || c == b'\t');
    if fim == ini {
        return None;
    }
    i = fim;
    // [a-f0-9]+
    let (ini, fim) = anda(b, i, |c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c));
    if fim == ini {
        return None;
    }
    i = fim;
    // \s+
    let (ini, fim) = anda(b, i, |c| c == b' ' || c == b'\t');
    if fim == ini {
        return None;
    }
    i = fim;
    // (\d+|-) seguido de \t
    let tamanho: i64 = if b.get(i) == Some(&b'-') {
        i += 1;
        0
    } else {
        let (ini, fim) = anda(b, i, |c| c.is_ascii_digit());
        if fim == ini {
            return None;
        }
        i = fim;
        linha[ini..fim].parse().unwrap_or(0)
    };
    if b.get(i) != Some(&b'\t') {
        return None;
    }
    i += 1;
    let caminho = &linha[i..];
    if caminho.is_empty() {
        return None;
    }
    Some((tamanho, caminho.to_string()))
}

/// `^readme(\.md|\.markdown|\.txt)?$`i sobre o nome-base.
fn eh_readme(base: &str) -> bool {
    let b = base.to_ascii_lowercase();
    matches!(
        b.as_str(),
        "readme" | "readme.md" | "readme.markdown" | "readme.txt"
    )
}

/// Soma recursiva dos tamanhos dos arquivos do repo — o
/// `RecursiveDirectoryIterator` do `getRepoMetadata`.
fn tamanho_dir(dir: &Path) -> i64 {
    let mut total: i64 = 0;
    let Ok(rd) = std::fs::read_dir(dir) else {
        return 0;
    };
    for entrada in rd.flatten() {
        let p = entrada.path();
        if p.is_dir() {
            total += tamanho_dir(&p);
        } else if p.is_file() {
            total += entrada.metadata().map(|m| m.len() as i64).unwrap_or(0);
        }
    }
    total
}

/// `GitBackend::getRepoMetadata` do PHP, passo a passo: HEAD
/// inválido escolhe branch (`main`, `master` ou a primeira) e
/// reaponta o HEAD simbólico; log de 15; árvore completa; README
/// pelo primeiro nome-base que casa; tamanho pela soma dos
/// arquivos do diretório.
pub fn metadados(repo: &Path) -> MetadadosRepo {
    let mut m = MetadadosRepo::vazio();
    if !repo.is_dir() {
        return m;
    }
    let mut rev = git_texto(repo, &["rev-parse", "--verify", "HEAD"]);
    if rev.trim().is_empty() {
        let branches = git_texto(
            repo,
            &["for-each-ref", "--format=%(refname:short)", "refs/heads/"],
        );
        if !branches.trim().is_empty() {
            let nomes: Vec<&str> = branches
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if !nomes.is_empty() {
                let escolhida = if nomes.contains(&"main") {
                    "main"
                } else if nomes.contains(&"master") {
                    "master"
                } else {
                    nomes[0]
                };
                let alvo = format!("refs/heads/{escolhida}");
                let _ = git_texto(repo, &["symbolic-ref", "HEAD", &alvo]);
                rev = git_texto(repo, &["rev-parse", "--verify", "HEAD"]);
            }
        }
    }
    let head_ref = git_texto(repo, &["rev-parse", "--abbrev-ref", "HEAD"]);
    let head_ref = head_ref.trim();
    if !head_ref.is_empty() && head_ref != "HEAD" {
        m.branch_padrao = head_ref.to_string();
    }
    if !rev.trim().is_empty() {
        m.tem_commits = true;
        let contagem = git_texto(repo, &["rev-list", "--count", "HEAD"]);
        m.total_commits = proto::php_int_str(contagem.trim());
        let log = git_texto(
            repo,
            &[
                "log",
                "-n",
                "15",
                "--pretty=format:%h|%an|%ad|%s",
                "--date=short",
            ],
        );
        if !log.trim().is_empty() {
            for linha in log.trim().lines() {
                let partes: Vec<&str> = linha.splitn(4, '|').collect();
                if partes.len() == 4 {
                    m.commits.push(CommitRepo {
                        hash: partes[0].to_string(),
                        autor: partes[1].to_string(),
                        data: partes[2].to_string(),
                        mensagem: partes[3].to_string(),
                    });
                }
            }
        }
        let arvore = git_texto(repo, &["ls-tree", "-r", "-l", "HEAD"]);
        if !arvore.trim().is_empty() {
            for linha in arvore.trim().lines() {
                if let Some((tamanho, caminho)) = analisar_linha_arvore(linha) {
                    if m.readme_nome.is_none() {
                        let base = caminho.rsplit('/').next().unwrap_or(&caminho);
                        if eh_readme(base) {
                            m.readme_nome = Some(caminho.clone());
                        }
                    }
                    m.arquivos.push(ArquivoRepo {
                        nome: caminho,
                        tamanho,
                    });
                }
            }
        }
        if let Some(nome) = m.readme_nome.clone() {
            if let Some(bytes) = conteudo_arquivo(repo, &nome) {
                m.readme_conteudo = Some(texto_bytes(&bytes));
            }
        }
    }
    m.tamanho = tamanho_dir(repo);
    m
}

/// `GitBackend::getFileContent`: `git show HEAD:<caminho>`;
/// `None` quando o git não produz saída (ausente ou vazio).
pub fn conteudo_arquivo(repo: &Path, caminho: &str) -> Option<Vec<u8>> {
    let alvo = format!("HEAD:{caminho}");
    git_bytes(repo, &["show", &alvo])
}

/// `GitBackend::getArchiveZip`: `git archive --format=zip HEAD`;
/// `None` quando o repo não tem commits.
pub fn arquivo_zip(repo: &Path) -> Option<Vec<u8>> {
    git_bytes(repo, &["archive", "--format=zip", "HEAD"])
}

/// A pkt-line do anúncio, montada à mão como no PHP:
/// `sprintf('%04x%s0000', $len, "# service=<serviço>\n")`.
fn pkt_servico(servico: &str) -> Vec<u8> {
    let linha = format!("# service={servico}\n");
    format!("{:04x}{}0000", linha.len() + 4, linha).into_bytes()
}

/// O corpo do `info/refs`: pkt-line do serviço + a saída do
/// `git <serviço> --stateless-rpc --advertise-refs <repo>`.
pub fn anuncio_refs(repo: &Path, servico: &str) -> Vec<u8> {
    let mut corpo = pkt_servico(servico);
    let comando = servico.strip_prefix("git-").unwrap_or(servico);
    if let Ok(o) = Command::new("git")
        .arg(comando)
        .arg("--stateless-rpc")
        .arg("--advertise-refs")
        .arg(repo)
        .stderr(Stdio::null())
        .output()
    {
        corpo.extend_from_slice(&o.stdout);
    }
    corpo
}

/// O RPC stateless do PHP: o corpo do pedido alimenta o
/// `git <serviço> --stateless-rpc <repo>`, o stderr é descartado
/// e a saída é devolvida com o código de saída do processo (o
/// receive-pack só reassar a página com código 0). A escrita do
/// stdin vai numa thread pra não travar com packs grandes.
pub fn rpc(repo: &Path, servico: &str, corpo: &[u8]) -> (Vec<u8>, Option<i32>) {
    let comando = servico.strip_prefix("git-").unwrap_or(servico);
    let mut filho = match Command::new("git")
        .arg(comando)
        .arg("--stateless-rpc")
        .arg(repo)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(f) => f,
        Err(_) => return (Vec::new(), None),
    };
    let mut entrada = filho.stdin.take();
    let corpo_vec = corpo.to_vec();
    let escritor = std::thread::spawn(move || {
        use std::io::Write;
        if let Some(mut e) = entrada.take() {
            let _ = e.write_all(&corpo_vec);
        }
    });
    let mut saida = Vec::new();
    if let Some(mut out) = filho.stdout.take() {
        let _ = out.read_to_end(&mut saida);
    }
    let _ = escritor.join();
    let codigo = filho.wait().ok().and_then(|s| s.code());
    (saida, codigo)
}

/// O inflate do filtro `zlib.inflate` (janela 15+32) do PHP
/// sobre o corpo do RPC: gzip pelo magic `1f 8b`, zlib pelo
/// cabeçalho; dado corrompido no meio devolve o que decodificou
/// até ali, como o filtro em stream.
pub fn inflar(corpo: &[u8]) -> Vec<u8> {
    let mut leitor: Box<dyn Read> = if corpo.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::GzDecoder::new(corpo))
    } else {
        Box::new(flate2::read::ZlibDecoder::new(corpo))
    };
    let mut saida = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match leitor.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => saida.extend_from_slice(&buf[..n]),
            Err(_) => break,
        }
    }
    saida
}

/// `RepoRenderer::getFileIcon`: o ícone pela extensão (já em
/// minúsculas, extraída como o `pathinfo` do PHP).
pub fn icone_arquivo(ext: &str) -> &'static str {
    match ext {
        "php" => "🐘",
        "rs" => "🦀",
        "go" => "🐹",
        "py" => "🐍",
        "js" | "mjs" | "cjs" => "🟨",
        "ts" | "mts" | "cts" => "🔷",
        "html" | "htm" => "🌐",
        "css" | "scss" | "sass" => "🎨",
        "json" => "📋",
        "md" | "markdown" => "📝",
        "sh" | "bash" | "zsh" => "💻",
        "c" | "h" | "cpp" | "hpp" => "⚙️",
        "sql" => "🗄️",
        "yml" | "yaml" | "toml" => "⚙️",
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" => "🖼️",
        "zip" | "tar" | "gz" => "📦",
        _ => "📄",
    }
}

/// A extensão como o `pathinfo(..., PATHINFO_EXTENSION)` do PHP:
/// depois do último ponto do nome-base, em minúsculas.
fn extensao(caminho: &str) -> String {
    let base = caminho.rsplit('/').next().unwrap_or(caminho);
    match base.rfind('.') {
        Some(i) => base[i + 1..].to_lowercase(),
        None => String::new(),
    }
}

/// `rawurlencode` do PHP: tudo fora de `[A-Za-z0-9-_.~]` vira
/// `%XX` maiúsculo — inclusive a `/` dos caminhos.
fn rawurlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `RepoRenderer::render` do PHP: a página completa do
/// repositório, byte a byte.
pub fn renderizar_pagina(meta: &MetadadosRepo, opcoes: &OpcoesRepo) -> String {
    let slug = proto::htmlspecialchars(opcoes.slug.as_deref().unwrap_or(""));
    let base = opcoes
        .base_url
        .as_deref()
        .unwrap_or("")
        .trim_end_matches('/');
    let tema = if opcoes.tema_padrao.as_deref() == Some("acad") {
        "acad"
    } else {
        "zine"
    };
    let data = markdown::formatar_data(opcoes.criado_em.unwrap_or_else(agora));
    let mut nome_bruto = opcoes.titulo.clone().unwrap_or_default();
    if nome_bruto.is_empty() || nome_bruto == slug {
        nome_bruto = slug.clone();
    }
    let nome = proto::htmlspecialchars(&nome_bruto);
    let clone_url = if !base.is_empty() && !slug.is_empty() {
        format!("{base}/{slug}.git")
    } else {
        format!("{slug}.git")
    };
    let clone_seguro = proto::htmlspecialchars(&clone_url);
    let zip_url = if !base.is_empty() && !slug.is_empty() {
        format!("{base}/{slug}/zip")
    } else {
        "#".to_string()
    };
    let zip_seguro = proto::htmlspecialchars(&zip_url);
    let branch_segura = proto::htmlspecialchars(&meta.branch_padrao);
    let kb_total = proto::numero_format_1(meta.tamanho as f64 / 1024.0);

    // Cartão de repositório vazio (heredoc do PHP, geometria
    // conferida na saída real).
    let vazio = if !meta.tem_commits {
        format!(
            "            <div class=\"repo-card repo-empty-card\">\n                <div class=\"repo-card-header\">\n                    <span class=\"repo-card-title\">🚀 Repositório Vazio / Quick Setup</span>\n                </div>\n                <div class=\"repo-card-body\">\n                    <p class=\"repo-empty-desc\">Este repositório Git foi criado e aguarda seu primeiro push.</p>\n                    \n                    <div class=\"repo-instructions-block\">\n                        <div class=\"repo-block-label\">Criar novo repositório local e empurrar:</div>\n                        <pre class=\"repo-code-box\"><code>mkdir {slug}\ncd {slug}\ngit init\necho \"# {slug}\" > README.md\ngit add README.md\ngit commit -m \"primeiro fuxico\"\ngit branch -M main\ngit remote add origin {clone_url}\ngit push -u origin main</code></pre>\n                    </div>\n\n                    <div class=\"repo-instructions-block\">\n                        <div class=\"repo-block-label\">Ou empurrar repositório Git local já existente:</div>\n                        <pre class=\"repo-code-box\"><code>git remote add origin {clone_url}\ngit branch -M main\ngit push -u origin main</code></pre>\n                    </div>\n                </div>\n            </div>"
        )
    } else {
        String::new()
    };

    // Cartão do README: o PHP só monta com conteúdo não-vazio
    // (`!empty` — a string "0" também fica de fora).
    let leia = if meta.tem_commits
        && meta
            .readme_conteudo
            .as_deref()
            .map(|c| !c.is_empty() && c != "0")
            .unwrap_or(false)
    {
        let nome_readme =
            proto::htmlspecialchars(meta.readme_nome.as_deref().unwrap_or("README.md"));
        let corpo_md = markdown::analisar(
            meta.readme_conteudo.as_deref().unwrap_or(""),
            &OpcoesMarkdown::default(),
        )
        .html;
        format!(
            "            <div class=\"repo-card repo-readme-card\">\n                <div class=\"repo-card-header\">\n                    <span class=\"repo-card-title\">📖 {nome_readme}</span>\n                </div>\n                <div class=\"repo-card-body markdown-content\">\n                    {corpo_md}\n                </div>\n            </div>"
        )
    } else {
        String::new()
    };

    // Cartão de arquivos: as linhas se concatenam sem separador.
    let arquivos_html = if meta.tem_commits {
        let mut linhas = String::new();
        for arquivo in &meta.arquivos {
            let icone = icone_arquivo(&extensao(&arquivo.nome));
            let url_bruta = format!("{base}/{slug}/raw/{}", rawurlencode(&arquivo.nome));
            let url_segura = proto::htmlspecialchars(&url_bruta);
            let caminho_seguro = proto::htmlspecialchars(&arquivo.nome);
            let kb = proto::numero_format_1(arquivo.tamanho as f64 / 1024.0);
            linhas.push_str(&format!(
                "                <tr class=\"repo-file-row\">\n                    <td class=\"repo-file-name\">\n                        <span class=\"repo-file-icon\">{icone}</span>\n                        <a href=\"{url_segura}\" class=\"repo-file-link\" title=\"Ver {caminho_seguro}\">{caminho_seguro}</a>\n                    </td>\n                    <td class=\"repo-file-size\">{kb} KB</td>\n                    <td class=\"repo-file-action\">\n                        <a href=\"{url_segura}\" class=\"repo-raw-btn\" target=\"_blank\" title=\"Arquivo raw\">raw</a>\n                    </td>\n                </tr>"
            ));
        }
        format!(
            "            <div class=\"repo-card repo-files-card\">\n                <div class=\"repo-card-header\">\n                    <span class=\"repo-card-title\">📁 Arquivos ({})</span>\n                    <a href=\"{zip_seguro}\" class=\"repo-btn repo-btn-download\" download=\"{slug}.zip\">\n                        📦 Baixar ZIP\n                    </a>\n                </div>\n                <div class=\"repo-table-wrapper\">\n                    <table class=\"repo-table\">\n                        <thead>\n                            <tr>\n                                <th>Nome</th>\n                                <th>Tamanho</th>\n                                <th>Ações</th>\n                            </tr>\n                        </thead>\n                        <tbody>\n                            {linhas}\n                        </tbody>\n                    </table>\n                </div>\n            </div>",
            meta.arquivos.len()
        )
    } else {
        String::new()
    };

    // Cartão de commits: idem, itens concatenados.
    let commits_html = if meta.tem_commits {
        let mut linhas = String::new();
        for commit in &meta.commits {
            let hash = proto::htmlspecialchars(&commit.hash);
            let mensagem = proto::htmlspecialchars(&commit.mensagem);
            let autor = proto::htmlspecialchars(&commit.autor);
            let data_c = proto::htmlspecialchars(&commit.data);
            linhas.push_str(&format!(
                "                <div class=\"repo-commit-item\">\n                    <div class=\"repo-commit-left\">\n                        <span class=\"repo-commit-hash\">{hash}</span>\n                        <span class=\"repo-commit-msg\">{mensagem}</span>\n                    </div>\n                    <div class=\"repo-commit-right\">\n                        <span class=\"repo-commit-author\">{autor}</span>\n                        <span class=\"repo-commit-date\">{data_c}</span>\n                    </div>\n                </div>"
            ));
        }
        format!(
            "            <div class=\"repo-card repo-commits-card\">\n                <div class=\"repo-card-header\">\n                    <span class=\"repo-card-title\">🌱 Histórico de Commits ({})</span>\n                </div>\n                <div class=\"repo-commits-list\">\n                    {linhas}\n                </div>\n            </div>",
            meta.commits.len()
        )
    } else {
        String::new()
    };

    let secoes =
        format!("        {vazio}\n        {leia}\n        {arquivos_html}\n        {commits_html}");
    PAGINA_REPO
        .replace("FXESTILOS9", ESTILOS_REPO)
        .replace("FXSECOES9", &secoes)
        .replace("FXNOME9", &nome)
        .replace("FXSLUG9", &slug)
        .replace("FXBASE9", base)
        .replace("FXCLONE9", &clone_seguro)
        .replace("FXBRANCH9", &branch_segura)
        .replace("FXCOMMITS9", &meta.total_commits.to_string())
        .replace("FKB9", &kb_total)
        .replace("FXDATA9", &data)
        .replace("FXTEMA9", tema)
}

#[cfg(test)]
mod testes_git81 {
    use super::*;

    #[test]
    fn linha_arvore_casos() {
        // Linha comum do `ls-tree -r -l`.
        assert_eq!(
            analisar_linha_arvore("100644 blob 0123abcd 34\tREADME.md"),
            Some((34, "README.md".to_string()))
        );
        // Tamanho `-` (gitlink/submódulo) vira 0.
        assert_eq!(
            analisar_linha_arvore("160000 commit 0123abcd -\tsub"),
            Some((0, "sub".to_string()))
        );
        // Caminho com espaços é o resto da linha.
        assert_eq!(
            analisar_linha_arvore("100644 blob 0123abcd 5\tmeu arquivo.txt"),
            Some((5, "meu arquivo.txt".to_string()))
        );
        // Sem a tabulação e o caminho, não casa — e o scanner
        // para no fim da linha sem sair dela.
        assert_eq!(analisar_linha_arvore("100644 blob 0123abcd 34"), None);
        assert_eq!(analisar_linha_arvore("100644 blob 0123abcd 34\t"), None);
        assert_eq!(analisar_linha_arvore("xyz"), None);
        assert_eq!(analisar_linha_arvore(""), None);
    }

    #[test]
    fn readme_casos() {
        assert!(eh_readme("README"));
        assert!(eh_readme("readme.md"));
        assert!(eh_readme("ReadMe.TXT"));
        assert!(eh_readme("README.markdown"));
        assert!(!eh_readme("leiame.md"));
        assert!(!eh_readme("xreadme.md"));
        assert!(!eh_readme("readme.rs"));
        assert!(!eh_readme("README.bak"));
    }

    #[test]
    fn icones_por_extensao() {
        // O mapa inteiro do `getFileIcon` do PHP, extensão a
        // extensão — apagar um braço muda o ícone pra 📄.
        let casos: &[(&str, &str)] = &[
            ("php", "🐘"),
            ("rs", "🦀"),
            ("go", "🐹"),
            ("py", "🐍"),
            ("js", "🟨"),
            ("mjs", "🟨"),
            ("cjs", "🟨"),
            ("ts", "🔷"),
            ("mts", "🔷"),
            ("cts", "🔷"),
            ("html", "🌐"),
            ("htm", "🌐"),
            ("css", "🎨"),
            ("scss", "🎨"),
            ("sass", "🎨"),
            ("json", "📋"),
            ("md", "📝"),
            ("markdown", "📝"),
            ("sh", "💻"),
            ("bash", "💻"),
            ("zsh", "💻"),
            ("c", "⚙️"),
            ("h", "⚙️"),
            ("cpp", "⚙️"),
            ("hpp", "⚙️"),
            ("sql", "🗄️"),
            ("yml", "⚙️"),
            ("yaml", "⚙️"),
            ("toml", "⚙️"),
            ("png", "🖼️"),
            ("jpg", "🖼️"),
            ("jpeg", "🖼️"),
            ("gif", "🖼️"),
            ("svg", "🖼️"),
            ("webp", "🖼️"),
            ("zip", "📦"),
            ("tar", "📦"),
            ("gz", "📦"),
            ("txt", "📄"),
            ("", "📄"),
        ];
        for (ext, icone) in casos {
            assert_eq!(icone_arquivo(ext), *icone, "extensão {ext}");
        }
        // E a extração da extensão como o pathinfo do PHP.
        assert_eq!(extensao("src/Main.RS"), "rs");
        assert_eq!(extensao("README"), "");
        assert_eq!(extensao("a/b/c.tar.gz"), "gz");
    }

    #[test]
    fn pagina_titulo_e_urls_sem_base() {
        let mut opcoes = OpcoesRepo {
            titulo: Some(String::new()),
            slug: Some("repo".to_string()),
            tema_padrao: None,
            criado_em: Some(1_700_000_000),
            base_url: None,
        };
        let pagina = renderizar_pagina(&MetadadosRepo::vazio(), &opcoes);
        // Título vazio cai pro slug (o `'' → slug` do render).
        assert!(
            pagina.contains("<title>repo · Repositório Git · Fuxico</title>"),
            "título devia ser o slug"
        );
        // Sem base, a URL de clone é "<slug>.git" — sem a barra
        // da base vazia — e a do ZIP é "#" (o botão mora no
        // cartão de arquivos, que pede commits).
        assert!(
            pagina.contains("git remote add origin repo.git"),
            "clone sem base"
        );
        let mut meta = MetadadosRepo::vazio();
        meta.tem_commits = true;
        meta.total_commits = 1;
        meta.arquivos = vec![ArquivoRepo {
            nome: "a.txt".to_string(),
            tamanho: 2,
        }];
        let pagina = renderizar_pagina(&meta, &opcoes);
        assert!(pagina.contains("href=\"#\""), "zip sem base é #");
        assert!(!pagina.contains("/repo/zip"), "zip sem base é #");
        // Com base, as duas URLs ganham o prefixo (o clone no
        // cartão de setup do repo vazio; o ZIP no de arquivos).
        opcoes.base_url = Some("http://paridade.local".to_string());
        let pagina = renderizar_pagina(&MetadadosRepo::vazio(), &opcoes);
        assert!(pagina.contains("git remote add origin http://paridade.local/repo.git"));
        let pagina = renderizar_pagina(&meta, &opcoes);
        assert!(pagina.contains("http://paridade.local/repo/zip"));
    }

    #[test]
    fn pagina_sem_criado_em_usa_agora() {
        // O `?? time()` do render do PHP: sem `criado_em`, a
        // data da página é a de agora — nunca a época 0.
        let opcoes = OpcoesRepo {
            titulo: Some("repo".to_string()),
            slug: Some("repo".to_string()),
            tema_padrao: None,
            criado_em: None,
            base_url: Some("http://paridade.local".to_string()),
        };
        let pagina = renderizar_pagina(&MetadadosRepo::vazio(), &opcoes);
        let agora = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let hoje = &markdown::formatar_data(agora)[..10];
        let ontem = &markdown::formatar_data(agora - 2)[..10];
        assert!(
            pagina.contains(hoje) || pagina.contains(ontem),
            "página sem criado_em devia trazer a data de agora"
        );
        assert!(!pagina.contains("1970-01-01"), "data caiu na época 0");
    }
}
