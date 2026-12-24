# Prepara una versión de FEROX para que las copias instaladas se actualicen solas.
#   .\publicar.ps1             compila, prueba y firma en target\publicar
#   .\publicar.ps1 -Publicar   además la sube a GitHub Releases
# Antes hay que subir `version` en Cargo.toml: solo se actualiza a un número mayor.
param([switch]$Publicar)
$ErrorActionPreference = 'Stop'
Set-Location $PSScriptRoot
$repositorio = 'BenjaminCarnero/ferox' # el mismo que FEED en src/update.rs

if ($Publicar) {
    # La versión se etiqueta sobre lo que hay en GitHub: tiene que ser justo este código.
    if (& git status --porcelain) { throw 'Hay cambios sin guardar en git.' }
    & git fetch --quiet origin
    if ((& git rev-parse HEAD) -ne (& git rev-parse '@{u}')) { throw 'Hay cambios sin subir a GitHub (git push).' }
}

# Sin esta clave nadie puede publicar actualizaciones, tampoco tú: guarda una copia en otro sitio.
$clave = Join-Path $env:USERPROFILE '.ferox\clave-publicacion.txt'
$publica = Join-Path $PSScriptRoot 'assets\clave-publica.bin'
if (-not (Test-Path $clave)) {
    if (Test-Path $publica) { throw "Falta $clave. Recupérala de tu copia: con otra, las copias instaladas no se actualizarían." }
    $opciones = New-Object Security.Cryptography.CngKeyCreationParameters
    $opciones.ExportPolicy = 'AllowPlaintextExport'
    $nueva = [Security.Cryptography.CngKey]::Create([Security.Cryptography.CngAlgorithm]::ECDsaP256, $null, $opciones)
    New-Item -ItemType Directory -Force (Split-Path $clave) | Out-Null
    [IO.File]::WriteAllText($clave, [Convert]::ToBase64String($nueva.Export([Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)))
    [IO.File]::WriteAllBytes($publica, $nueva.Export([Security.Cryptography.CngKeyBlobFormat]::EccPublicBlob))
    "Clave nueva en $clave. Guarda una copia."
}

$raiz = Join-Path $PSScriptRoot '.toolchain'
$env:RUSTUP_HOME = "$raiz\rustup"; $env:CARGO_HOME = "$raiz\cargo"; $env:CARGO_TARGET_DIR = 'target\webview2'
$env:PATH = "$raiz\rustup\toolchains\1.100.1-x86_64-pc-windows-msvc\bin;$env:PATH"
# cargo escribe su progreso como si fueran errores; lo que cuenta es el código de salida.
$ErrorActionPreference = 'Continue'
foreach ($paso in @('test', '--offline'), @('build', '--release', '--offline')) {
    & cargo @paso
    if ($LASTEXITCODE) { throw "Falló: cargo $paso" }
}
$ErrorActionPreference = 'Stop'

$version = [regex]::Match((Get-Content Cargo.toml -Raw), '(?m)^version = "([\d.]+)"').Groups[1].Value
$salida = Join-Path $PSScriptRoot 'target\publicar'
New-Item -ItemType Directory -Force $salida | Out-Null
Copy-Item 'target\webview2\release\ferox.exe' "$salida\ferox.exe" -Force
$resumen = (Get-FileHash "$salida\ferox.exe" -Algorithm SHA256).Hash.ToLower()
$datos = "{`"version`":`"$version`",`"sha256`":`"$resumen`"}"
$cng = [Security.Cryptography.CngKey]::Import([Convert]::FromBase64String([IO.File]::ReadAllText($clave)), [Security.Cryptography.CngKeyBlobFormat]::EccPrivateBlob)
$firma = (New-Object Security.Cryptography.ECDsaCng $cng).SignData([Text.Encoding]::UTF8.GetBytes($datos), [Security.Cryptography.HashAlgorithmName]::SHA256)
[IO.File]::WriteAllText("$salida\ferox.txt", [Convert]::ToBase64String($firma) + "`n" + $datos)
"FEROX $version preparado en $salida"

if ($Publicar) {
    & gh release create "v$version" "$salida\ferox.exe" "$salida\ferox.txt" --repo $repositorio --title "FEROX $version" --latest --generate-notes
    if ($LASTEXITCODE) { throw 'GitHub no aceptó la versión.' }
}
