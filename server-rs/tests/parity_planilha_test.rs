//! Paridade do ponto tipado do render de planilhas (#80): o fragmento
//! que a biblioteca interna (`RenderizadorBiblioteca`, sobre a crate
//! `joaju-planilhas` do registro da Gambi) produz é o mesmo que o
//! binário de referência `joaju-planilhas render` escreve no stdout —
//! o comportamento que o PHP (#67) injeta na página do share, com os
//! tetos do `SpreadsheetRenderer` do PHP preservados.
//!
//! As planilhas de prova são geradas pela API da própria crate
//! (`Planilha::nova`/`definir_celula`/`salvar_xlsx_bytes`). Sem o
//! binário de referência, o teste de comparação é ignorado com aviso,
//! como o `php` ausente nas outras suítes de paridade; as âncoras de
//! comportamento (escape, formato pt-BR, erros, tetos) rodam sempre.

use std::io::Write;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use fuxico_server_rs::render::{PlanilhaRenderer, RenderError, RenderizadorBiblioteca};
use joaju_planilhas::Planilha;

/// Planilha básica: texto que pede escape, número que pede formato
/// pt-BR agrupado e fórmula com soma dos dois.
fn xlsx_basica() -> Vec<u8> {
    let mut p = Planilha::nova("dezembro").unwrap();
    p.definir_celula(0, 1, 1, "<script>alert(1)</script>")
        .unwrap();
    p.definir_celula(0, 1, 2, "2.500,00").unwrap();
    p.definir_celula(0, 2, 1, "344,65").unwrap();
    p.definir_celula(0, 3, 1, "=B1+A2").unwrap();
    p.salvar_xlsx_bytes().unwrap()
}

/// Planilha que estoura os dois limites de exibição (500×50): 501
/// linhas e 51 colunas de números.
fn xlsx_truncada() -> Vec<u8> {
    let mut p = Planilha::nova("grande").unwrap();
    for linha in 1..=501 {
        p.definir_celula(0, linha, 1, "1").unwrap();
    }
    for coluna in 2..=51 {
        p.definir_celula(0, 1, coluna, "1").unwrap();
    }
    p.salvar_xlsx_bytes().unwrap()
}

/// Planilha recém-criada, sem célula preenchida: a dimensão que a
/// engine reporta é 1×1 (A1), e o fragmento é a tabela de uma célula
/// vazia — conferido contra o binário de referência.
fn xlsx_vazia() -> Vec<u8> {
    Planilha::nova("vazia")
        .unwrap()
        .salvar_xlsx_bytes()
        .unwrap()
}

/// O binário de referência: `JOAJU_PLANILHAS_BIN`, senão
/// `joaju-planilhas` no PATH, senão o binário da rodada real do
/// mocambo#86 (`~/workspace/e2e-real-tools/`, 0.1.0-dev.3 — a dev.4
/// não mudou o comportamento do render, só a anatomia do repo).
fn binario_referencia() -> Option<PathBuf> {
    if let Ok(caminho) = std::env::var("JOAJU_PLANILHAS_BIN") {
        let p = PathBuf::from(caminho);
        if p.exists() {
            return Some(p);
        }
    }
    if Command::new("joaju-planilhas")
        .arg("--versao")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        return Some(PathBuf::from("joaju-planilhas"));
    }
    if let Ok(home) = std::env::var("HOME") {
        let p = PathBuf::from(home).join("workspace/e2e-real-tools/joaju-planilhas");
        if p.exists() {
            return Some(p);
        }
    }
    None
}

/// Roda o binário de referência como o PHP faz (`render`, bytes no
/// stdin, fragmento no stdout, sem shell).
fn render_referencia(bin: &PathBuf, xlsx: &[u8]) -> (bool, Vec<u8>) {
    let mut filho = Command::new(bin)
        .arg("render")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sobe o binário de referência");
    filho
        .stdin
        .as_mut()
        .unwrap()
        .write_all(xlsx)
        .expect("escreve o xlsx no stdin");
    let saida = filho.wait_with_output().expect("espera o binário");
    (saida.status.success(), saida.stdout)
}

#[test]
fn fragmento_da_biblioteca_e_o_do_binario_de_referencia() {
    let Some(bin) = binario_referencia() else {
        eprintln!("joaju-planilhas de referência ausente: comparação ignorada");
        return;
    };
    let renderer = RenderizadorBiblioteca;
    for (nome, xlsx) in [
        ("básica", xlsx_basica()),
        ("truncada", xlsx_truncada()),
        ("vazia", xlsx_vazia()),
    ] {
        let (ok, esperado) = render_referencia(&bin, &xlsx);
        assert!(ok, "binário de referência aceita a planilha {nome}");
        let fragmento = renderer
            .render_fragment(&xlsx)
            .unwrap_or_else(|e| panic!("biblioteca renderiza a planilha {nome}: {e}"));
        assert_eq!(
            fragmento.as_bytes(),
            esperado.as_slice(),
            "fragmento da biblioteca é o do binário, byte a byte ({nome})"
        );
    }

    // Bytes que não são planilha: o binário sai com erro (e o PHP
    // degrada com null); a biblioteca devolve PlanilhaInvalida.
    let falsos = b"PK\x03\x04bytes-falsos-de-xlsx-para-o-duble";
    let (ok, _) = render_referencia(&bin, falsos);
    assert!(!ok, "binário de referência recusa bytes falsos");
    assert!(matches!(
        renderer.render_fragment(falsos),
        Err(RenderError::PlanilhaInvalida(_))
    ));
}

#[test]
fn comportamento_ancora_escape_formato_e_truncamento() {
    let renderer = RenderizadorBiblioteca;

    let fragmento = renderer.render_fragment(&xlsx_basica()).unwrap();
    assert!(fragmento.starts_with("<div class=\"planilha\">\n"));
    // A aba gerada pela API da crate chama-se Sheet1 (o nome de
    // `Planilha::nova` é o do caderno, não o da aba).
    assert!(fragmento.contains("<h2>Sheet1</h2>"));
    // Conteúdo de terceiro escapa sempre (spec 67).
    assert!(fragmento.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert!(!fragmento.contains("<script>alert(1)</script>"));
    // Número sai formatado em pt-BR agrupado, com a classe numérica.
    assert!(fragmento.contains("<td class=\"planilha-numero\">2.500,00</td>"));
    // Fórmula sai pelo valor calculado (2500 + 344,65).
    assert!(fragmento.contains(">2.844,65</td>"));

    let truncada = renderer.render_fragment(&xlsx_truncada()).unwrap();
    assert!(truncada.contains("planilha-truncada"));
    assert!(truncada.contains("1 linha(s) fora da exibição;"));
    assert!(truncada.contains("1 coluna(s) fora da exibição;"));

    let vazia = renderer.render_fragment(&xlsx_vazia()).unwrap();
    assert!(vazia.contains("<tr><td></td></tr>"));
}

#[test]
fn erros_e_tetos_do_ponto_tipado() {
    let renderer = RenderizadorBiblioteca;

    // Vazio: o PHP devolve null (degrada); aqui, PlanilhaInvalida.
    assert!(matches!(
        renderer.render_fragment(b""),
        Err(RenderError::PlanilhaInvalida(_))
    ));
    // Lixo que nem zip é.
    assert!(matches!(
        renderer.render_fragment(b"isto nao e uma planilha"),
        Err(RenderError::PlanilhaInvalida(_))
    ));
    // Acima do teto de entrada do PHP (25 MiB), nem tenta abrir.
    let grande = vec![0u8; fuxico_server_rs::render::MAX_RENDER_BYTES + 1];
    assert!(matches!(
        renderer.render_fragment(&grande),
        Err(RenderError::PlanilhaInvalida(_))
    ));
}
