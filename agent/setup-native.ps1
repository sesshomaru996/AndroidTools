$ErrorActionPreference = 'Stop'
$engine = Join-Path $PSScriptRoot 'app/src/main/jni/vendor/hev-socks5-tunnel'
$commit = 'b9b9b7b9b0febe32bb5d8cdb9ffa414d94242b75'
if (!(Test-Path -LiteralPath (Join-Path $engine '.git'))) {
    git clone --depth 1 --branch 2.9.3 https://github.com/heiher/hev-socks5-tunnel.git $engine
    if ($LASTEXITCODE -ne 0) { throw 'Could not download the VPN engine.' }
}
$head = git -C $engine rev-parse HEAD
if ($LASTEXITCODE -ne 0 -or $head -ne $commit) { throw "Expected VPN engine revision $commit." }
git -C $engine submodule update --init --recursive --depth 1
if ($LASTEXITCODE -ne 0) { throw 'Could not download the pinned VPN engine dependencies.' }

# The engine updates counters on its worker while the agent reads them on its control thread.
$tunnel = Join-Path $engine 'src/hev-socks5-tunnel.c'
$contents = [IO.File]::ReadAllText($tunnel)
if ($contents.Contains('static size_t stat_tx_packets;')) {
    $contents = $contents.Replace('static size_t stat_', 'static _Atomic uint64_t stat_')
    [IO.File]::WriteAllText($tunnel, $contents)
}

# Git on Windows commonly checks out symlinks as regular files. Turn the
# upstream header symlinks into equivalent forwarding headers without admin access.
foreach ($part in @('.', 'src/core', 'third-part/yaml', 'third-part/lwip', 'third-part/hev-task-system')) {
    $source = Join-Path $engine $part
    $entries = git -C $source ls-files -s
    if ($LASTEXITCODE -ne 0) { throw "Could not list linked headers in $part." }
    foreach ($entry in $entries) {
        if ($entry -notmatch '^120000 [0-9a-f]+ 0\t(.+\.h)$') { continue }
        $link = Get-Item -LiteralPath (Join-Path $source $Matches[1])
        if ($link.LinkType) { continue }
        $target = [IO.File]::ReadAllText($link.FullName).Trim()
        if ($target.StartsWith('#include ')) { continue }
        [IO.File]::WriteAllText($link.FullName, ('#include "' + $target + '"' + [Environment]::NewLine))
    }
}
