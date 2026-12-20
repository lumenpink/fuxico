<?php

declare(strict_types=1);

test('laravel/pint fora da faixa do advisory PKSA-dsy9-9bhh-pkx6', function () {
    $lock = json_decode((string) file_get_contents(dirname(__DIR__, 2).'/composer.lock'), true);

    $version = null;
    foreach (['packages', 'packages-dev'] as $section) {
        foreach ($lock[$section] ?? [] as $package) {
            if (($package['name'] ?? null) === 'laravel/pint') {
                $version = ltrim((string) $package['version'], 'v');
                break 2;
            }
        }
    }

    expect($version)->not->toBeNull();
    expect(version_compare((string) $version, '1.32.2', '>='))->toBeTrue();
});
