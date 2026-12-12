<?php

declare(strict_types=1);

use Fuxico\Database;
use Fuxico\SpreadsheetRenderer;

$planilhaEnv = new class
{
    public string $tempDir = '';

    /** @var resource|null */
    public $upstreamProc = null;

    /** @var resource|null */
    public $fuxicoProc = null;

    public string $fuxicoBase = '';

    public string $stubLog = '';

    public const XLSX_BYTES = "PK\x03\x04bytes-falsos-de-xlsx-para-o-duble";

    public const FRAGMENT = '<div class="planilha"><section class="planilha-aba"><h2>dezembro</h2>'
        .'<table class="planilha-tabela"><tbody><tr><td>&lt;script&gt;alert(1)&lt;/script&gt;</td>'
        .'<td class="planilha-numero">2.500,00</td></tr></tbody></table></section></div>';

    public function startServers(bool $withStub = true, bool $upstreamGone = false): void
    {
        $this->stubLog = $this->tempDir.'/stub-stdin.bin';
        $stub = $this->tempDir.'/joaju-planilhas-duble';
        // Dublê do binário da crate: guarda o stdin e devolve o
        // fragmento já escapado, como o render de verdade.
        file_put_contents($stub, "#!/bin/sh\ncat > ".escapeshellarg($this->stubLog)."\n"
            .'printf %s '.escapeshellarg(self::FRAGMENT)."\n");
        chmod($stub, 0755);

        $upstreamPort = random_int(20000, 45000);
        $upstreamBase = 'http://127.0.0.1:'.$upstreamPort;
        $router = $this->tempDir.'/upstream-router.php';
        file_put_contents($router, $upstreamGone
            ? '<?php http_response_code(410); echo "gone";'
            : '<?php header("Content-Type: application/vnd.openxmlformats-officedocument.spreadsheetml.sheet");'
                .' header("Content-Length: '.strlen(self::XLSX_BYTES).'");'
                .' echo '.var_export(self::XLSX_BYTES, true).';');
        $proc = proc_open(
            [PHP_BINARY, '-S', '127.0.0.1:'.$upstreamPort, $router],
            [['pipe', 'r'], ['file', $this->tempDir.'/upstream.log', 'a'], ['file', $this->tempDir.'/upstream.log', 'a']],
            $pipes
        );
        assert(is_resource($proc));
        $this->upstreamProc = $proc;

        $dataDir = $this->tempDir.'/data';
        mkdir($dataDir.'/files', 0755, true);
        file_put_contents($dataDir.'/files/planilha-nativa', self::XLSX_BYTES);
        $token = 'moca_tok_0123456789abcdef0123456789abcdef';
        $db = new Database($dataDir.'/fuxico.sqlite');
        $mime = 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet';
        $db->createItem([
            'slug' => 'planilha-nativa',
            'original_name' => 'contas <b>.xlsx',
            'mime_type' => $mime,
            'size_bytes' => strlen(self::XLSX_BYTES),
            'x_token' => 'tok-nativa',
            'created_at' => time(),
            'expires_at' => null,
            'type' => 'file',
            'file_path' => 'planilha-nativa',
        ]);
        $db->createItem([
            'slug' => 'planilha-mocambo',
            'original_name' => 'contas.xlsx',
            'mime_type' => $mime,
            'size_bytes' => strlen(self::XLSX_BYTES),
            'x_token' => 'tok-mocambo',
            'user_id' => 'mocambo',
            'created_at' => time(),
            'expires_at' => null,
            'type' => 'file',
            'source' => 'mocambo',
            'mocambo_meta' => json_encode([
                'mocambo_token' => $token,
                'stream_url' => $upstreamBase.'/api/internal/stream/'.$token,
            ]),
        ]);
        unset($db);

        $fuxicoPort = random_int(20000, 45000);
        $this->fuxicoBase = 'http://127.0.0.1:'.$fuxicoPort;
        $env = array_merge(getenv() ?: [], [
            'FUXICO_DATA_DIR' => $dataDir,
            'FUXICO_PUBLIC_MODE' => 'true',
            'FUXICO_MOCAMBO_STREAM_BASE_URL' => $upstreamBase,
            'FUXICO_PLANILHA_BIN' => $withStub ? $stub : $this->tempDir.'/binario-que-nao-existe',
        ]);
        $proc = proc_open(
            [PHP_BINARY, '-S', '127.0.0.1:'.$fuxicoPort, dirname(__DIR__, 2).'/index.php'],
            [['pipe', 'r'], ['file', $this->tempDir.'/fuxico.log', 'a'], ['file', $this->tempDir.'/fuxico.log', 'a']],
            $pipes,
            dirname(__DIR__, 2),
            $env
        );
        assert(is_resource($proc));
        $this->fuxicoProc = $proc;
        usleep(400_000);
    }

    public function stopServers(): void
    {
        foreach (['fuxicoProc', 'upstreamProc'] as $prop) {
            if (is_resource($this->$prop)) {
                proc_terminate($this->$prop);
                proc_close($this->$prop);
                $this->$prop = null;
            }
        }
    }

    /**
     * @return array{status: int, body: string}
     */
    public function get(string $path, bool $browser = true): array
    {
        $header = $browser
            ? "Accept: text/html\r\nUser-Agent: Mozilla/5.0\r\n"
            : "Accept: */*\r\nUser-Agent: curl/8.5.0\r\n";
        $context = stream_context_create(['http' => [
            'method' => 'GET',
            'header' => $header,
            'ignore_errors' => true,
            'timeout' => 10,
        ]]);
        $body = (string) file_get_contents($this->fuxicoBase.$path, false, $context);
        $status = 0;
        foreach ($http_response_header ?? [] as $line) {
            if (preg_match('#^HTTP/\S+ (\d{3})#', $line, $m)) {
                $status = (int) $m[1];
            }
        }

        return ['status' => $status, 'body' => $body];
    }
};

beforeEach(function () use ($planilhaEnv) {
    $planilhaEnv->tempDir = sys_get_temp_dir().'/fuxico_planilha_test_'.uniqid();
    mkdir($planilhaEnv->tempDir, 0755, true);
});

afterEach(function () use ($planilhaEnv) {
    $planilhaEnv->stopServers();
    if (is_dir($planilhaEnv->tempDir)) {
        $files = new RecursiveIteratorIterator(
            new RecursiveDirectoryIterator($planilhaEnv->tempDir, RecursiveDirectoryIterator::SKIP_DOTS),
            RecursiveIteratorIterator::CHILD_FIRST
        );
        foreach ($files as $fileinfo) {
            $fileinfo->isDir() ? rmdir($fileinfo->getRealPath()) : unlink($fileinfo->getRealPath());
        }
        rmdir($planilhaEnv->tempDir);
    }
});

test('planilha nativa em navegador renderiza tabela e mantem download', function () use ($planilhaEnv) {
    $planilhaEnv->startServers();

    $page = $planilhaEnv->get('/planilha-nativa');
    expect($page['status'])->toBe(200)
        ->and($page['body'])->toContain('planilha-tabela')
        ->and($page['body'])->toContain('2.500,00')
        // Fragmento escapado não é desfeito e nome cru não injeta HTML.
        ->and($page['body'])->toContain('&lt;script&gt;')
        ->and($page['body'])->not->toContain('<script>alert')
        ->and($page['body'])->toContain('contas &lt;b&gt;.xlsx')
        ->and($page['body'])->toContain('/planilha-nativa/r');
    // O binário recebeu os bytes originais por stdin.
    expect(file_get_contents($planilhaEnv->stubLog))->toBe($planilhaEnv::XLSX_BYTES);

    // Download continua sendo o arquivo original, byte a byte.
    $download = $planilhaEnv->get('/planilha-nativa/r', browser: false);
    expect($download['status'])->toBe(200)
        ->and($download['body'])->toBe($planilhaEnv::XLSX_BYTES);

    // Terminal continua recebendo o cru, sem página.
    $curl = $planilhaEnv->get('/planilha-nativa', browser: false);
    expect($curl['body'])->toBe($planilhaEnv::XLSX_BYTES);
});

test('planilha do mocambo renderiza a partir do stream reverso', function () use ($planilhaEnv) {
    $planilhaEnv->startServers();

    $page = $planilhaEnv->get('/planilha-mocambo');
    expect($page['status'])->toBe(200)
        ->and($page['body'])->toContain('planilha-tabela')
        ->and($page['body'])->toContain('/planilha-mocambo/r');
    expect(file_get_contents($planilhaEnv->stubLog))->toBe($planilhaEnv::XLSX_BYTES);
});

test('share do mocambo revogado responde 410 sem renderizar', function () use ($planilhaEnv) {
    $planilhaEnv->startServers(upstreamGone: true);

    $page = $planilhaEnv->get('/planilha-mocambo');
    expect($page['status'])->toBe(410)
        ->and($page['body'])->not->toContain('planilha-tabela');
});

test('sem o binario degrada para a pagina de pre-download', function () use ($planilhaEnv) {
    $planilhaEnv->startServers(withStub: false);

    $page = $planilhaEnv->get('/planilha-nativa');
    expect($page['status'])->toBe(200)
        ->and($page['body'])->toContain('Pré-Download')
        ->and($page['body'])->not->toContain('planilha-tabela');
});

test('deteccao de planilha por extensao e mime', function () {
    expect(SpreadsheetRenderer::isSpreadsheet(['original_name' => 'a.XLSX', 'mime_type' => 'application/octet-stream']))->toBeTrue()
        ->and(SpreadsheetRenderer::isSpreadsheet(['original_name' => 'a.bin', 'mime_type' => 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet']))->toBeTrue()
        ->and(SpreadsheetRenderer::isSpreadsheet(['original_name' => 'a.pdf', 'mime_type' => 'application/pdf']))->toBeFalse()
        ->and(SpreadsheetRenderer::isSpreadsheet(['original_name' => 'a.xls', 'mime_type' => 'application/vnd.ms-excel']))->toBeFalse();
});
