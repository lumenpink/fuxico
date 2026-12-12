<?php

declare(strict_types=1);

use Fuxico\App;
use Fuxico\Config;
use Fuxico\Database;
use Fuxico\Storage;

$expirationEnv = new class
{
    public string $tempDir = '';

    public ?Config $config = null;

    public ?Database $db = null;

    public ?App $app = null;

    /** @var resource|null */
    public $upstreamProc = null;

    public function app(): App
    {
        assert($this->app !== null);

        return $this->app;
    }

    public function db(): Database
    {
        assert($this->db !== null);

        return $this->db;
    }

    public function config(): Config
    {
        assert($this->config !== null);

        return $this->config;
    }

    public function startUpstream(int $status, string $body): string
    {
        $port = random_int(20000, 45000);
        $router = $this->tempDir.'/upstream-router.php';
        file_put_contents($router, '<?php http_response_code('.$status.'); echo '.var_export($body, true).';');

        $proc = proc_open(
            [PHP_BINARY, '-S', '127.0.0.1:'.$port, $router],
            [['pipe', 'r'], ['file', $this->tempDir.'/upstream.log', 'a'], ['file', $this->tempDir.'/upstream.log', 'a']],
            $pipes
        );
        assert(is_resource($proc));
        $this->upstreamProc = $proc;

        usleep(300_000);

        return 'http://127.0.0.1:'.$port;
    }

    public function stopUpstream(): void
    {
        if (is_resource($this->upstreamProc)) {
            proc_terminate($this->upstreamProc);
            proc_close($this->upstreamProc);
            $this->upstreamProc = null;
        }
    }
};

beforeEach(function () use ($expirationEnv) {
    $expirationEnv->tempDir = sys_get_temp_dir().'/fuxico_moca_expiration_'.uniqid();
    mkdir($expirationEnv->tempDir.'/files', 0755, true);

    $expirationEnv->config = new Config;
    $expirationEnv->config->publicMode = true;
    $expirationEnv->config->baseUrl = 'https://2lp.in';
    $expirationEnv->config->authTokens = ['mestre-secret-token'];
    $expirationEnv->config->mocamboSecret = 'segredo-validacao-teste';
    $expirationEnv->config->mocamboStreamBaseUrl = 'http://100.64.0.2:8080';

    $expirationEnv->db = new Database($expirationEnv->tempDir.'/fuxico.sqlite');
    $storage = new Storage($expirationEnv->tempDir, $expirationEnv->tempDir.'/files');
    $expirationEnv->app = new App($expirationEnv->config, $expirationEnv->db, $storage);

    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-validacao-teste';
    unset($_SERVER['HTTP_AUTHORIZATION']);
    $_GET = [];
    $_POST = [];
});

afterEach(function () use ($expirationEnv) {
    $expirationEnv->stopUpstream();
    unset($_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN']);
    if (is_dir($expirationEnv->tempDir)) {
        $files = new RecursiveIteratorIterator(
            new RecursiveDirectoryIterator($expirationEnv->tempDir, RecursiveDirectoryIterator::SKIP_DOTS),
            RecursiveIteratorIterator::CHILD_FIRST
        );
        foreach ($files as $fileinfo) {
            $fileinfo->isDir() ? rmdir($fileinfo->getRealPath()) : unlink($fileinfo->getRealPath());
        }
        rmdir($expirationEnv->tempDir);
    }
});

$expirationPayload = function (string $slug, array $overrides = []): array {
    $token = 'moca_tok_0123456789abcdef0123456789abcdef';

    return array_merge([
        'slug' => $slug,
        'file_name' => 'documento_moca.pdf',
        'file_size' => 1024,
        'mime_type' => 'application/pdf',
        'mocambo_token' => $token,
        'mocambo_stream_url' => 'http://100.64.0.2:8080/api/internal/stream/'.$token,
    ], $overrides);
};

$postExpirationShare = function (array $payload) use ($expirationEnv): array {
    $_SERVER['REQUEST_METHOD'] = 'POST';
    $_SERVER['REQUEST_URI'] = '/api/mocambo/share';
    $_SERVER['CONTENT_TYPE'] = 'application/json';
    http_response_code(200);
    $expirationEnv->app()->setMockRawInput(json_encode($payload));
    ob_start();
    $expirationEnv->app()->handleRequest();
    $body = (string) ob_get_clean();

    return [http_response_code(), json_decode($body, true)];
};

test('expires_at do mocambo mais cedo que o ttl prevalece', function () use ($expirationEnv, $expirationPayload, $postExpirationShare) {
    $mocamboExpiresAt = time() + 3600;

    [$status] = $postExpirationShare($expirationPayload('expira-mocambo', [
        'ttl' => '7d',
        'expires_at' => $mocamboExpiresAt,
    ]));

    expect($status)->toBe(201);

    $item = $expirationEnv->db()->findBySlug('expira-mocambo');
    expect((int) $item['expires_at'])->toBe($mocamboExpiresAt);

    $meta = json_decode((string) $item['mocambo_meta'], true);
    expect($meta['mocambo_expires_at'])->toBe($mocamboExpiresAt);
});

test('ttl mais cedo que o expires_at do mocambo prevalece', function () use ($expirationEnv, $expirationPayload, $postExpirationShare) {
    $antes = time();

    [$status] = $postExpirationShare($expirationPayload('expira-ttl', [
        'ttl' => '1h',
        'expires_at' => time() + 7 * 86400,
    ]));

    expect($status)->toBe(201);

    $item = $expirationEnv->db()->findBySlug('expira-ttl');
    expect((int) $item['expires_at'])->toBeGreaterThanOrEqual($antes + 3600)
        ->and((int) $item['expires_at'])->toBeLessThanOrEqual(time() + 3600);
});

test('expires_at ja vencido nao registra share', function () use ($expirationEnv, $expirationPayload, $postExpirationShare) {
    [$status] = $postExpirationShare($expirationPayload('expira-vencido', [
        'expires_at' => time() - 60,
    ]));

    expect($status)->toBe(422)
        ->and($expirationEnv->db()->findBySlug('expira-vencido'))->toBeNull();
});

test('stream com upstream 410 responde 410 e apaga o item orfao', function () use ($expirationEnv) {
    $base = $expirationEnv->startUpstream(410, 'Share revoked or expired');
    $expirationEnv->config()->mocamboStreamBaseUrl = $base;
    $token = 'moca_tok_0123456789abcdef0123456789abcdef';

    $expirationEnv->db()->createItem([
        'slug' => 'share-revogado',
        'original_name' => 'revogado.pdf',
        'mime_type' => 'application/pdf',
        'size_bytes' => 4,
        'x_token' => 'tok-revogado',
        'user_id' => 'mocambo',
        'created_at' => time(),
        'expires_at' => null,
        'type' => 'file',
        'source' => 'mocambo',
        'mocambo_meta' => json_encode([
            'mocambo_token' => $token,
            'stream_url' => $base.'/api/internal/stream/'.$token,
        ]),
    ]);

    $_SERVER['REQUEST_METHOD'] = 'GET';
    $_SERVER['REQUEST_URI'] = '/share-revogado';
    $_SERVER['HTTP_ACCEPT'] = '*/*';
    $_SERVER['HTTP_USER_AGENT'] = 'curl/8.5.0';
    http_response_code(200);
    ob_start();
    $expirationEnv->app()->handleRequest();
    $body = (string) ob_get_clean();

    expect(http_response_code())->toBe(410)
        ->and($body)->not->toContain('Share revoked or expired')
        ->and($expirationEnv->db()->findBySlug('share-revogado'))->toBeNull();
});

test('stream com upstream 200 entrega os bytes e mantem o item', function () use ($expirationEnv) {
    $conteudo = '%PDF-1.4 conteudo do mocambo';
    $base = $expirationEnv->startUpstream(200, $conteudo);
    $expirationEnv->config()->mocamboStreamBaseUrl = $base;
    $token = 'moca_tok_0123456789abcdef0123456789abcdef';

    $expirationEnv->db()->createItem([
        'slug' => 'share-vivo',
        'original_name' => 'vivo.pdf',
        'mime_type' => 'application/pdf',
        'size_bytes' => strlen($conteudo),
        'x_token' => 'tok-vivo',
        'user_id' => 'mocambo',
        'created_at' => time(),
        'expires_at' => null,
        'type' => 'file',
        'source' => 'mocambo',
        'mocambo_meta' => json_encode([
            'mocambo_token' => $token,
            'stream_url' => $base.'/api/internal/stream/'.$token,
        ]),
    ]);

    $_SERVER['REQUEST_METHOD'] = 'GET';
    $_SERVER['REQUEST_URI'] = '/share-vivo';
    $_SERVER['HTTP_ACCEPT'] = '*/*';
    $_SERVER['HTTP_USER_AGENT'] = 'curl/8.5.0';
    http_response_code(200);
    ob_start();
    $expirationEnv->app()->handleRequest();
    $body = (string) ob_get_clean();

    expect($body)->toBe($conteudo)
        ->and($expirationEnv->db()->findBySlug('share-vivo'))->not->toBeNull();
});
