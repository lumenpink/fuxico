<?php

declare(strict_types=1);

use Fuxico\Config;

test('default configuration values', function () {
    $config = new Config;

    expect($config->publicMode)->toBeFalse();
    expect($config->authTokens)->toBe([]);
    expect($config->filenameLength)->toBe(5);
    expect($config->secretFilenameLength)->toBe(16);
    expect($config->maxUploadSize)->toBe(524288000);
});

test('authorization is fail-closed when no master tokens are configured', function () {
    $config = new Config;
    $config->authTokens = [];

    // Lista vazia: nenhuma ficha autentica como mestre (#84). Antes da
    // correção, qualquer ficha apresentada era aceita (fail-open).
    expect($config->isAuthorized('qualquer-ficha'))->toBeFalse();
    expect($config->isAuthorized('Bearer qualquer-ficha'))->toBeFalse();
    expect($config->isAuthorized(null))->toBeFalse();
    expect($config->isAuthorized(''))->toBeFalse();
});

test('authorization checks with master tokens and bearer prefix', function () {
    $config = new Config;
    $config->authTokens = ['test-master-token'];

    expect($config->isAuthorized('test-master-token'))->toBeTrue();
    expect($config->isAuthorized('Bearer test-master-token'))->toBeTrue();
    expect($config->isAuthorized('wrong_token'))->toBeFalse();
    expect($config->isAuthorized(null))->toBeFalse();
    expect($config->isAuthorized(''))->toBeFalse();
});
