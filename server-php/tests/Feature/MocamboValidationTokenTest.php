<?php

declare(strict_types=1);

use Fuxico\App;
use Fuxico\Config;
use Fuxico\Database;
use Fuxico\Storage;

$validationEnv = new class
{
    public string $tempDir = '';

    public ?Config $config = null;

    public ?Database $db = null;

    public ?App $app = null;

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
};

beforeEach(function () use ($validationEnv) {
    $validationEnv->tempDir = sys_get_temp_dir().'/fuxico_moca_validation_'.uniqid();
    mkdir($validationEnv->tempDir.'/files', 0755, true);

    $validationEnv->config = new Config;
    $validationEnv->config->publicMode = true;
    $validationEnv->config->baseUrl = 'https://2lp.in';
    $validationEnv->config->authTokens = ['mestre-secret-token'];
    $validationEnv->config->mocamboSecret = 'segredo-validacao-teste';
    $validationEnv->config->mocamboStreamBaseUrl = 'http://100.64.0.2:8080';

    $validationEnv->db = new Database($validationEnv->tempDir.'/fuxico.sqlite');
    $storage = new Storage($validationEnv->tempDir, $validationEnv->tempDir.'/files');
    $validationEnv->app = new App($validationEnv->config, $validationEnv->db, $storage);

    unset($_SERVER['HTTP_AUTHORIZATION'], $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN']);
    $_GET = [];
    $_POST = [];
});

afterEach(function () use ($validationEnv) {
    unset($_SERVER['HTTP_AUTHORIZATION'], $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN']);
    if (is_dir($validationEnv->tempDir)) {
        $files = new RecursiveIteratorIterator(
            new RecursiveDirectoryIterator($validationEnv->tempDir, RecursiveDirectoryIterator::SKIP_DOTS),
            RecursiveIteratorIterator::CHILD_FIRST
        );
        foreach ($files as $fileinfo) {
            $fileinfo->isDir() ? rmdir($fileinfo->getRealPath()) : unlink($fileinfo->getRealPath());
        }
        rmdir($validationEnv->tempDir);
    }
});

$mocamboPayload = function (string $slug, array $overrides = []): array {
    $token = 'moca_tok_0123456789abcdef0123456789abcdef';

    return array_merge([
        'slug' => $slug,
        'file_name' => 'documento_moca.pdf',
        'file_size' => 1024,
        'mime_type' => 'application/pdf',
        'mocambo_token' => $token,
        'mocambo_stream_url' => 'http://100.64.0.2:8080/api/internal/stream/'.$token,
        'ttl' => '24h',
    ], $overrides);
};

$postShare = function (array $payload) use ($validationEnv): array {
    $_SERVER['REQUEST_METHOD'] = 'POST';
    $_SERVER['REQUEST_URI'] = '/api/mocambo/share';
    $_SERVER['CONTENT_TYPE'] = 'application/json';
    http_response_code(200);
    $validationEnv->app()->setMockRawInput(json_encode($payload));
    ob_start();
    $validationEnv->app()->handleRequest();
    $body = (string) ob_get_clean();

    return [http_response_code(), json_decode($body, true)];
};

test('estranho sem token de validacao nao registra share', function () use ($validationEnv, $mocamboPayload, $postShare) {
    [$status] = $postShare($mocamboPayload('share-estranho'));

    expect($status)->toBe(401)
        ->and($validationEnv->db()->findBySlug('share-estranho'))->toBeNull();
});

test('token mestre do fuxico nao substitui o token de validacao do mocambo', function () use ($validationEnv, $mocamboPayload, $postShare) {
    $_SERVER['HTTP_AUTHORIZATION'] = 'Bearer mestre-secret-token';

    [$status] = $postShare($mocamboPayload('share-mestre'));

    expect($status)->toBe(401)
        ->and($validationEnv->db()->findBySlug('share-mestre'))->toBeNull();
});

test('token de validacao errado nao registra share', function () use ($validationEnv, $mocamboPayload, $postShare) {
    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-errado';

    [$status] = $postShare($mocamboPayload('share-errado'));

    expect($status)->toBe(401)
        ->and($validationEnv->db()->findBySlug('share-errado'))->toBeNull();
});

test('sem segredo configurado a integracao fica fechada', function () use ($validationEnv, $mocamboPayload, $postShare) {
    $validationEnv->config()->mocamboSecret = '';
    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'qualquer-coisa';

    [$status] = $postShare($mocamboPayload('share-sem-segredo'));

    expect($status)->toBe(503)
        ->and($validationEnv->db()->findBySlug('share-sem-segredo'))->toBeNull();
});

test('stream_url fora da base esperada e recusada mesmo com token valido', function () use ($validationEnv, $mocamboPayload, $postShare) {
    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-validacao-teste';
    $token = 'moca_tok_0123456789abcdef0123456789abcdef';

    $urlsArbitrarias = [
        'http://169.254.169.254/latest/meta-data/',
        'https://exemplo.com/api/internal/stream/'.$token,
        'http://100.64.0.2:8080/api/files/'.$token,
        'http://100.64.0.2:8080/api/internal/stream/moca_tok_outro-token-qualquer',
        'http://100.64.0.2:8080/api/internal/stream/'.$token.'?debug=1',
        'http://usuario:senha@100.64.0.2:8080/api/internal/stream/'.$token,
    ];

    foreach ($urlsArbitrarias as $i => $url) {
        $slug = 'share-arbitrario-'.$i;
        [$status] = $postShare($mocamboPayload($slug, ['mocambo_stream_url' => $url]));

        expect($status)->toBe(422)
            ->and($validationEnv->db()->findBySlug($slug))->toBeNull();
    }
});

test('share legitimo do mocambo funciona e delete exige o mesmo token', function () use ($validationEnv, $mocamboPayload, $postShare) {
    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-validacao-teste';

    [$status, $data] = $postShare($mocamboPayload('share-legitimo'));

    expect($status)->toBe(201)
        ->and($data['slug'])->toBe('share-legitimo');

    $item = $validationEnv->db()->findBySlug('share-legitimo');
    expect($item)->not->toBeNull()
        ->and($item['source'])->toBe('mocambo');

    // DELETE sem token não apaga
    unset($_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN']);
    $_SERVER['REQUEST_METHOD'] = 'DELETE';
    $_SERVER['REQUEST_URI'] = '/api/mocambo/share/share-legitimo';
    http_response_code(200);
    ob_start();
    $validationEnv->app()->handleRequest();
    ob_end_clean();

    expect(http_response_code())->toBe(401)
        ->and($validationEnv->db()->findBySlug('share-legitimo'))->not->toBeNull();

    // DELETE com token válido apaga
    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-validacao-teste';
    http_response_code(200);
    ob_start();
    $validationEnv->app()->handleRequest();
    $delData = json_decode((string) ob_get_clean(), true);

    expect(http_response_code())->toBe(200)
        ->and($delData['success'])->toBeTrue()
        ->and($validationEnv->db()->findBySlug('share-legitimo'))->toBeNull();
});

test('delete via mocambo nao apaga item nativo', function () use ($validationEnv) {
    $validationEnv->db()->createItem([
        'slug' => 'item-nativo',
        'original_name' => 'nativo.txt',
        'mime_type' => 'text/plain',
        'size_bytes' => 4,
        'x_token' => 'tok-nativo',
        'user_id' => 'admin',
        'created_at' => time(),
        'expires_at' => null,
        'type' => 'file',
        'source' => 'native',
    ]);

    $_SERVER['HTTP_X_MOCAMBO_VALIDATION_TOKEN'] = 'segredo-validacao-teste';
    $_SERVER['REQUEST_METHOD'] = 'DELETE';
    $_SERVER['REQUEST_URI'] = '/api/mocambo/share/item-nativo';
    http_response_code(200);
    ob_start();
    $validationEnv->app()->handleRequest();
    ob_end_clean();

    expect(http_response_code())->toBe(404)
        ->and($validationEnv->db()->findBySlug('item-nativo'))->not->toBeNull();
});

test('stream de item legado com url fora da base nao busca a url e apaga o item', function () use ($validationEnv) {
    $validationEnv->db()->createItem([
        'slug' => 'share-legado',
        'original_name' => 'legado.pdf',
        'mime_type' => 'application/pdf',
        'size_bytes' => 4,
        'x_token' => 'tok-legado',
        'user_id' => 'admin',
        'created_at' => time(),
        'expires_at' => null,
        'type' => 'file',
        'source' => 'mocambo',
        'mocambo_meta' => json_encode([
            'mocambo_token' => 'moca_tok_0123456789abcdef0123456789abcdef',
            'stream_url' => 'http://127.0.0.1:9/api/internal/stream/moca_tok_0123456789abcdef0123456789abcdef',
        ]),
    ]);

    $_SERVER['REQUEST_METHOD'] = 'GET';
    $_SERVER['REQUEST_URI'] = '/share-legado';
    $_SERVER['HTTP_ACCEPT'] = '*/*';
    $_SERVER['HTTP_USER_AGENT'] = 'curl/8.5.0';
    http_response_code(200);
    ob_start();
    $validationEnv->app()->handleRequest();
    ob_end_clean();

    expect(http_response_code())->toBe(410)
        ->and($validationEnv->db()->findBySlug('share-legado'))->toBeNull();
});
