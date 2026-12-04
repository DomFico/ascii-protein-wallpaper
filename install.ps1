# Installs ASCII Protein Wallpaper for the current user. Nothing needs admin rights.
#   irm https://raw.githubusercontent.com/DomFico/ascii-protein-wallpaper/main/install.ps1 | iex
& {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue'
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12
    $name = 'ascii-protein-wallpaper'
    $from = if ($env:APW_FROM) { $env:APW_FROM } else { "https://github.com/DomFico/$name/releases/latest/download" }
    $dir = if ($env:APW_DIR) { $env:APW_DIR } else { "$env:LOCALAPPDATA\Programs\$name" }
    $exe = "$dir\$name.exe"
    $file = "$name-windows-x86_64.exe"
    New-Item -ItemType Directory -Force $dir | Out-Null

    Write-Host 'Downloading...'
    $new = "$dir\new.exe"
    try {
        Invoke-WebRequest -UseBasicParsing "$from/$file" -OutFile $new
        $want = (Invoke-WebRequest -UseBasicParsing "$from/$file.sha256").Content
        if ($want -is [byte[]]) { $want = [Text.Encoding]::ASCII.GetString($want) }
    } catch { Write-Host "The download failed. Please try again later. ($_)"; return }
    if ((Get-FileHash $new -Algorithm SHA256).Hash -ne $want.Trim().Split(' ')[0]) {
        Remove-Item $new
        Write-Host 'The download was damaged. Please try again.'
        return
    }

    # Stop an older copy so it can be replaced.
    if (Test-Path $exe) {
        Start-Process $exe stop -Wait -WindowStyle Hidden
        Start-Sleep 1
    }
    Move-Item -Force $new $exe
    Start-Process $exe install -Wait -WindowStyle Hidden

    # Let the name work in new terminals.
    $path = [string][Environment]::GetEnvironmentVariable('Path', 'User')
    if (($path -split ';') -notcontains $dir) {
        [Environment]::SetEnvironmentVariable('Path', (($path.TrimEnd(';'), $dir) -ne '' -join ';'), 'User')
    }
    $env:Path += ";$dir"
    $p = Start-Process $exe -PassThru
    Start-Sleep 2
    if ($p.HasExited) { Write-Host "Installed, but it could not start. To see why, run: $name start"; return }
    Write-Host 'Done. Your protein is on the desktop.'
    Write-Host "Stop it any time with: $name stop"
    Write-Host "Start it again with: $name start"
}
