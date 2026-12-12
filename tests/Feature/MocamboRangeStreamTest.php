<?php

declare(strict_types=1);

use Fuxico\Database;

$rangeEnv = new class
{
    public string $tempDir = '';

    /** @var resource|null */
    public $upstreamProc = null;

    /** @var resource|null */
    public $fuxicoProc = null;

    public string $fuxicoBase = '';

    public string $rangeLog = '';

    public const CONTENT = '0123456789ABCDEF';

    public function startServers(): void
    {
        $this->rangeLog = $this->tempDir.'/upstream-range.log';
        $router = $this->tempDir.'/upstream-router.php';
        // Upstream imitando o Mocambo atual: ignora Range, sempre 200 inteiro.
        file_put_contents($router, '<?php file_put_contents('
            .var_export($this->rangeLog, true)
            .', ($_SERVER["HTTP_RANGE"] ?? "-").PHP_EOL, FILE_APPEND);'
            .' header("Content-Type: video/mp4");'
            .' header("Content-Length: '.strlen(self::CONTENT).'");'
            .' echo '.var_export(self::CONTENT, true).';');

        $upstreamPort = random_int(20000, 45000);
        $upstreamBase = 'http://127.0.0.1:'.$upstreamPort;
        $proc = proc_open(
            [PHP_BINARY, '-S', '127.0.0.1:'.$upstreamPort, $router],
            [['pipe', 'r'], ['file', $this->tempDir.'/upstream.log', 'a'], ['file', $this->tempDir.'/upstream.log', 'a']],
            $pipes
        );
        assert(is_resource($proc));
        $this->upstreamProc = $proc;
        $this->waitPort($upstreamPort);

        $dataDir = $this->tempDir.'/data';
        mkdir($dataDir.'/files', 0755, true);
        $token = 'moca_tok_0123456789abcdef0123456789abcdef';
        $db = new Database($dataDir.'/fuxico.sqlite');
        $db->createItem([
            'slug' => 'share-range',
            'original_name' => 'video.mp4',
            'mime_type' => 'video/mp4',
            'size_bytes' => strlen(self::CONTENT),
            'x_token' => 'tok-range',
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
        $this->waitPort($fuxicoPort);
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

    private function waitPort(int $port): void
    {
        for ($i = 0; $i < 50; $i++) {
            $sock = @fsockopen('127.0.0.1', $port, $errno, $errstr, 0.2);
            if ($sock !== false) {
                fclose($sock);

                return;
            }
            usleep(100_000);
        }
        throw new RuntimeException("servidor nao subiu na porta {$port}");
    }

    /**
     * @return array{status: int, headers: array<string, string>, body: string}
     */
    public function get(?string $range): array
    {
        $header = "Accept: */*\r\nUser-Agent: curl/8.5.0\r\n";
        if ($range !== null) {
            $header .= 'Range: '.$range."\r\n";
        }
        $context = stream_context_create(['http' => [
            'method' => 'GET',
            'header' => $header,
            'ignore_errors' => true,
            'timeout' => 10,
        ]]);
        $body = (string) file_get_contents($this->fuxicoBase.'/share-range', false, $context);

        $status = 0;
        $headers = [];
        foreach ($http_response_header ?? [] as $line) {
            if (preg_match('#^HTTP/\S+ (\d{3})#', $line, $m)) {
                $status = (int) $m[1];
            } elseif (str_contains($line, ':')) {
                [$name, $value] = explode(':', $line, 2);
                $headers[strtolower(trim($name))] = trim($value);
            }
        }

        return ['status' => $status, 'headers' => $headers, 'body' => $body];
    }
};

beforeEach(function () use ($rangeEnv) {
    $rangeEnv->tempDir = sys_get_temp_dir().'/fuxico_moca_range_'.uniqid();
    mkdir($rangeEnv->tempDir, 0755, true);
    $rangeEnv->startServers();
});

afterEach(function () use ($rangeEnv) {
    $rangeEnv->stopServers();
    if (is_dir($rangeEnv->tempDir)) {
        $files = new RecursiveIteratorIterator(
            new RecursiveDirectoryIterator($rangeEnv->tempDir, RecursiveDirectoryIterator::SKIP_DOTS),
            RecursiveIteratorIterator::CHILD_FIRST
        );
        foreach ($files as $fileinfo) {
            $fileinfo->isDir() ? rmdir($fileinfo->getRealPath()) : unlink($fileinfo->getRealPath());
        }
        rmdir($rangeEnv->tempDir);
    }
});

test('range valido fatia o stream quando upstream responde 200 inteiro', function () use ($rangeEnv) {
    $res = $rangeEnv->get('bytes=4-9');

    expect($res['status'])->toBe(206)
        ->and($res['body'])->toBe('456789')
        ->and($res['headers']['content-range'] ?? null)->toBe('bytes 4-9/16')
        ->and($res['headers']['content-length'] ?? null)->toBe('6')
        ->and($res['headers']['accept-ranges'] ?? null)->toBe('bytes')
        ->and((string) file_get_contents($rangeEnv->rangeLog))->toContain('bytes=4-9');
});

test('range aberto e sufixo funcionam', function () use ($rangeEnv) {
    $aberto = $rangeEnv->get('bytes=12-');
    expect($aberto['status'])->toBe(206)
        ->and($aberto['body'])->toBe('CDEF')
        ->and($aberto['headers']['content-range'] ?? null)->toBe('bytes 12-15/16');

    $sufixo = $rangeEnv->get('bytes=-4');
    expect($sufixo['status'])->toBe(206)
        ->and($sufixo['body'])->toBe('CDEF')
        ->and($sufixo['headers']['content-range'] ?? null)->toBe('bytes 12-15/16');

    $alem = $rangeEnv->get('bytes=14-999');
    expect($alem['status'])->toBe(206)
        ->and($alem['body'])->toBe('EF')
        ->and($alem['headers']['content-range'] ?? null)->toBe('bytes 14-15/16');
});

test('range insatisfazivel ou invalido responde 416 sem apagar o item', function () use ($rangeEnv) {
    $alem = $rangeEnv->get('bytes=16-20');
    expect($alem['status'])->toBe(416)
        ->and($alem['headers']['content-range'] ?? null)->toBe('bytes */16')
        ->and($alem['headers']['accept-ranges'] ?? null)->toBe('bytes');

    $invalido = $rangeEnv->get('bytes=banana');
    expect($invalido['status'])->toBe(416)
        ->and($invalido['headers']['content-range'] ?? null)->toBe('bytes */16');

    // Item continua vivo depois dos 416.
    $vivo = $rangeEnv->get(null);
    expect($vivo['status'])->toBe(200)
        ->and($vivo['body'])->toBe($rangeEnv::CONTENT);
});

test('sem range continua 200 com corpo inteiro e accept-ranges', function () use ($rangeEnv) {
    $res = $rangeEnv->get(null);

    expect($res['status'])->toBe(200)
        ->and($res['body'])->toBe($rangeEnv::CONTENT)
        ->and($res['headers']['content-length'] ?? null)->toBe('16')
        ->and($res['headers']['accept-ranges'] ?? null)->toBe('bytes')
        ->and($res['headers'])->not->toHaveKey('content-range');
});
