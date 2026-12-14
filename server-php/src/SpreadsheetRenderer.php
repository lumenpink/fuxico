<?php

declare(strict_types=1);

namespace Fuxico;

/**
 * Exibição de planilha compartilhada na borda (spec 67): fragmento
 * HTML renderizado pelo binário `joaju-planilhas render` da crate
 * joaju-planilhas (bytes do XLSX por stdin, fragmento escapado e
 * truncado no stdout), com download do original pelo stream
 * existente. Sem binário, ou em qualquer falha, quem chama degrada
 * para a página de pré-download — como o diagrama Joaju degrada
 * quando o serviço não responde.
 */
class SpreadsheetRenderer
{
    public const MIME_XLSX = 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet';

    /** Teto de bytes para renderizar; acima, só pré-download. */
    public const MAX_RENDER_BYTES = 25 * 1024 * 1024;

    /** Teto do fragmento aceito do binário. */
    private const MAX_FRAGMENT_BYTES = 8 * 1024 * 1024;

    private const TIMEOUT_SECONDS = 15;

    /**
     * @param  array<string, mixed>  $item
     */
    public static function isSpreadsheet(array $item): bool
    {
        $mime = strtolower(trim((string) ($item['mime_type'] ?? '')));
        if ($mime === self::MIME_XLSX) {
            return true;
        }
        $name = (string) ($item['original_name'] ?? '');

        return strtolower(pathinfo($name, PATHINFO_EXTENSION)) === 'xlsx';
    }

    /**
     * Fragmento HTML da planilha, ou null se o render não estiver
     * disponível (desligado, binário ausente, erro, timeout).
     */
    public static function renderFragment(string $bytes, ?string $bin = null): ?string
    {
        if (getenv('FUXICO_DISABLE_PLANILHA') === '1' || $bytes === '') {
            return null;
        }
        if (strlen($bytes) > self::MAX_RENDER_BYTES) {
            return null;
        }
        $bin ??= (string) (getenv('FUXICO_PLANILHA_BIN') ?: 'joaju-planilhas');
        if (trim($bin) === '') {
            return null;
        }

        // argv em array: sem shell, nada do arquivo vira comando.
        $process = @proc_open(
            [$bin, 'render'],
            [['pipe', 'r'], ['pipe', 'w'], ['pipe', 'w']],
            $pipes
        );
        if (! is_resource($process)) {
            return null;
        }
        [$stdin, $stdout, $stderr] = $pipes;
        stream_set_blocking($stdin, false);
        stream_set_blocking($stdout, false);
        stream_set_blocking($stderr, false);

        $written = 0;
        $total = strlen($bytes);
        $fragment = '';
        $deadline = microtime(true) + (float) self::TIMEOUT_SECONDS;
        $stdinOpen = true;
        while (true) {
            if (microtime(true) > $deadline) {
                proc_terminate($process, 9);
                fclose($stdin);
                fclose($stdout);
                fclose($stderr);
                proc_close($process);

                return null;
            }
            $read = [$stdout, $stderr];
            $write = $stdinOpen ? [$stdin] : [];
            $except = null;
            $ready = @stream_select($read, $write, $except, 0, 200_000);
            if ($ready === false) {
                break;
            }
            if ($stdinOpen && in_array($stdin, $write, true)) {
                $chunk = @fwrite($stdin, substr($bytes, $written, 65536));
                if ($chunk === false) {
                    fclose($stdin);
                    $stdinOpen = false;
                } else {
                    $written += $chunk;
                    if ($written >= $total) {
                        fclose($stdin);
                        $stdinOpen = false;
                    }
                }
            }
            foreach ($read as $stream) {
                $chunk = fread($stream, 65536);
                if ($chunk === false || $chunk === '') {
                    continue;
                }
                if ($stream === $stdout) {
                    $fragment .= $chunk;
                    if (strlen($fragment) > self::MAX_FRAGMENT_BYTES) {
                        proc_terminate($process, 9);
                        if ($stdinOpen) {
                            fclose($stdin);
                        }
                        fclose($stdout);
                        fclose($stderr);
                        proc_close($process);

                        return null;
                    }
                }
                // stderr é drenado e descartado: diagnóstico do
                // binário não vai para a página de quem recebe.
            }
            $status = proc_get_status($process);
            if (! $status['running'] && feof($stdout)) {
                break;
            }
        }
        if ($stdinOpen) {
            fclose($stdin);
        }
        // Drena o restante já produzido antes de fechar.
        $rest = stream_get_contents($stdout);
        if (is_string($rest)) {
            $fragment .= $rest;
        }
        fclose($stdout);
        fclose($stderr);
        $exitCode = proc_close($process);

        if ($exitCode !== 0 || trim($fragment) === '' || strlen($fragment) > self::MAX_FRAGMENT_BYTES) {
            return null;
        }

        return $fragment;
    }

    /**
     * Página de exibição: fragmento renderizado + download do
     * original. O fragmento já vem escapado da crate; aqui só o
     * nome do arquivo e o slug entram, escapados.
     *
     * @param  array<string, mixed>  $item
     */
    public static function renderPage(array $item, string $fragment): string
    {
        $slug = htmlspecialchars((string) ($item['slug'] ?? ''), ENT_QUOTES, 'UTF-8');
        $filename = htmlspecialchars((string) ($item['original_name'] ?: $item['slug'] ?? ''), ENT_QUOTES, 'UTF-8');
        $size = (int) ($item['size_bytes'] ?? $item['size'] ?? 0);
        $formattedSize = match (true) {
            $size >= 1073741824 => number_format($size / 1073741824, 2).' GB',
            $size >= 1048576 => number_format($size / 1048576, 2).' MB',
            $size >= 1024 => number_format($size / 1024, 2).' KB',
            default => $size.' B',
        };

        return <<<HTML
<!DOCTYPE html>
<html lang="pt">
<head>
    <meta charset="UTF-8">
    <meta name="viewport" content="width=device-width, initial-scale=1.0">
    <title>{$filename} - Fuxico</title>
    <meta property="og:type" content="website">
    <meta property="og:title" content="{$filename} — Fuxico">
    <meta property="og:description" content="Planilha compartilhada via Fuxico ({$formattedSize})">
    <meta property="og:image" content="/{$slug}/og.png">
    <link href="https://fonts.googleapis.com/css2?family=Anton&family=Space+Mono:wght@400;700&family=Space+Grotesk:wght@500;700&display=swap" rel="stylesheet">
    <style>
        :root {
            --bg-color: #121016;
            --card-bg: #1a1622;
            --text-main: #f5f4ef;
            --text-muted: #9f97ad;
            --acid-yellow: #e2f835;
            --electric-pink: #ff2a85;
            --font-display: 'Anton', sans-serif;
            --font-mono: 'Space Mono', monospace;
        }
        * { box-sizing: border-box; margin: 0; padding: 0; }
        body {
            background-color: var(--bg-color);
            color: var(--text-main);
            font-family: var(--font-mono);
            min-height: 100vh;
            padding: 24px 16px;
        }
        .container.planilha-pagina {
            background: var(--card-bg);
            border: 2px solid var(--electric-pink);
            box-shadow: 6px 6px 0px #0a080d;
            max-width: 1100px;
            margin: 0 auto;
            padding: 32px 24px;
        }
        .title {
            font-family: var(--font-display);
            font-size: 1.8rem;
            color: var(--acid-yellow);
            word-break: break-all;
            margin-bottom: 8px;
        }
        .meta { color: var(--text-muted); font-size: 0.9rem; margin-bottom: 20px; }
        .actions { margin-bottom: 24px; }
        .btn {
            display: inline-block;
            padding: 12px 20px;
            font-family: var(--font-mono);
            font-weight: bold;
            text-decoration: none;
            border: 2px solid #000;
        }
        .btn-download { background: var(--acid-yellow); color: #121016; }
        .btn-download:hover { background: #ccee22; }
        .planilha-aba { margin-bottom: 32px; overflow-x: auto; }
        .planilha-aba h2 {
            font-family: var(--font-display);
            font-size: 1.2rem;
            color: var(--text-main);
            margin-bottom: 12px;
            word-break: break-all;
        }
        .planilha-tabela { border-collapse: collapse; font-size: 0.9rem; }
        .planilha-tabela td {
            border: 1px solid #383047;
            padding: 6px 10px;
            white-space: nowrap;
            max-width: 420px;
            overflow: hidden;
            text-overflow: ellipsis;
        }
        .planilha-tabela tr:nth-child(even) td { background: #121016; }
        .planilha-numero { text-align: right; }
        .planilha-truncada, .planilha-vazia { color: var(--text-muted); margin-top: 12px; font-size: 0.9rem; }
    </style>
</head>
<body>
    <div class="container planilha-pagina">
        <h1 class="title">{$filename}</h1>
        <p class="meta">Planilha compartilhada via Fuxico ({$formattedSize})</p>
        <div class="actions">
            <a href="/{$slug}/r" class="btn btn-download">⚡ Baixar planilha original ({$formattedSize})</a>
        </div>
{$fragment}
    </div>
</body>
</html>
HTML;
    }
}
