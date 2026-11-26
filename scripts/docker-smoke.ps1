# SPDX-License-Identifier: Apache-2.0
# Docker smoke test: build, run, health, non-root check.
# Exits 0 with a documented skip when Docker is unavailable.

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
Push-Location $root
try {
    if (-not (Get-Command docker -ErrorAction SilentlyContinue)) {
        Write-Output 'Docker is not available; docker smoke test skipped.'
        exit 0
    }

    $image = 'rmock-rust:smoke'
    $container = "rmock-smoke-$PID"
    $mappings = Join-Path $root 'target/smoke-mappings'
    New-Item -ItemType Directory -Force -Path $mappings | Out-Null
    docker build -t $image .
    if ($LASTEXITCODE -ne 0) { throw 'docker build failed' }

    docker run -d --name $container -p 18080:8080 -v "${mappings}:/home/rmock/mappings" $image
    if ($LASTEXITCODE -ne 0) { throw 'docker run failed' }

    $healthy = $false
    for ($i = 0; $i -lt 30; $i++) {
        Start-Sleep -Seconds 1
        $health = docker inspect --format '{{.State.Health.Status}}' $container 2>$null
        if ($health -eq 'healthy') { $healthy = $true; break }
        $state = docker inspect --format '{{.State.Status}}' $container 2>$null
        if ($state -eq 'exited') { break }
    }

    if (-not $healthy) {
        docker logs $container
        throw 'container did not become healthy'
    }

    $uid = docker exec $container id -u
    if ($uid.Trim() -eq '0') { throw 'container is running as root' }

    $response = docker exec $container wget -qO- http://127.0.0.1:8080/__admin/health
    if ($response -notmatch 'healthy') { throw 'unexpected health response' }

    Write-Output "Docker smoke test passed (uid=$uid, health=$response)"
}
finally {
    if (Get-Command docker -ErrorAction SilentlyContinue) {
        docker rm -f $container 2>$null | Out-Null
    }
    Pop-Location
}
