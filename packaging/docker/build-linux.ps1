# Compile la version Linux depuis Windows, dans un conteneur Arch (Docker Desktop).
#
#   .\packaging\docker\build-linux.ps1          # binaire release
#   .\packaging\docker\build-linux.ps1 -Test    # lance aussi les tests
#
# Les sources sont montées telles quelles (modifications non commitées comprises).
# Résultat : target\linux\soundboard-rs (à copier sur la machine Linux).
# Le registre cargo et le dossier de compilation sont gardés dans des volumes Docker :
# les compilations suivantes sont incrémentales.

param([switch]$Test)

# Pas d'ErrorActionPreference = 'Stop' : Docker écrit sa progression sur stderr, ce que
# PowerShell 5.1 prendrait pour une erreur. Les codes de retour sont vérifiés à la place.
$root = (Resolve-Path "$PSScriptRoot\..\..").Path
$image = 'soundboard-linux-build'

docker build -t $image $PSScriptRoot
if ($LASTEXITCODE -ne 0) { throw "docker build a échoué" }

$steps = @('cargo build --release --locked')
if ($Test) { $steps = @('cargo test --release --locked') + $steps }
$steps += 'install -Dm755 /target/release/soundboard /src/target/linux/soundboard-rs'

docker run --rm `
    -v "${root}:/src" `
    -v soundboard-cargo-registry:/root/.cargo/registry `
    -v soundboard-linux-target:/target `
    -e CARGO_TARGET_DIR=/target `
    $image bash -c ($steps -join ' && ')
if ($LASTEXITCODE -ne 0) { throw "la compilation Linux a échoué" }

Get-Item "$root\target\linux\soundboard-rs" | Select-Object FullName, Length, LastWriteTime
