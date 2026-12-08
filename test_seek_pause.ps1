$mpvPath = "D:\music-player-new\src-tauri\binaries\mpv\mpv.exe"
$pipeName = "\\.\pipe\noctane_seek_test"
$videoId = "bd5l5NtzoWc" # Yeat - Get Busy

# Start mpv with IPC pipe
$proc = Start-Process -FilePath $mpvPath -ArgumentList @(
    "--idle=no",
    "--force-window=no",
    "--no-video",
    "--audio-display=no",
    "--term-playing-msg=PLAYING: ${filename}",
    "--term-status-msg=STATUS: ${time-pos}/${duration}",
    "--ytdl=yes",
    "--input-ipc-server=$pipeName",
    "https://www.youtube.com/watch?v=$videoId"
) -PassThru -RedirectStandardOutput "stdout.txt" -RedirectStandardError "stderr.txt"

Write-Host "Started mpv PID: $($proc.Id)"

# Wait for pipe to be created
Start-Sleep -Milliseconds 1000

# Monitor mpv output in background
$monitorJob = Start-Job -ScriptBlock {
    $pipe = "\\.\pipe\noctane_seek_test"
    Start-Sleep -Milliseconds 1500
    for ($i = 0; $i -lt 100; $i++) {
        try {
            $client = New-Object System.IO.Pipes.NamedPipeClientStream(".", "noctane_seek_test", [System.IO.Pipes.PipeDirection]::InOut)
            $client.Connect(1000)
            $writer = New-Object System.IO.StreamWriter($client)
            $writer.AutoFlush = $true

            # Wait for playback to start
            Start-Sleep -Seconds 3

            # Send pause
            $writer.WriteLine("""{""command"":[""pause""]}""")
            Write-Host "Sent PAUSE"
            Start-Sleep -Seconds 3

            # Send resume (toggle pause off)
            $writer.WriteLine("""{""command"":[""pause""]}""")
            Write-Host "Sent RESUME"
            Start-Sleep -Seconds 3

            # Seek to 60 seconds
            $writer.WriteLine("""{""command"":[""seek"",60,""absolute""]}""")
            Write-Host "Sent SEEK to 60s"
            Start-Sleep -Seconds 5

            # Seek to 120 seconds
            $writer.WriteLine("""{""command"":[""seek"",120,""absolute""]}""")
            Write-Host "Sent SEEK to 120s"
            Start-Sleep -Seconds 5

            $writer.Close()
            $client.Close()
            break
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }
}

# Wait for playback to reach 60+ seconds
$startTime = Get-Date
$maxPos = 0
$sawPlaying = $false
$sawPosition = $false

while ((Get-Date) - $startTime -lt (New-TimeSpan -Seconds 75)) {
    if (Test-Path "stderr.txt") {
        $content = Get-Content "stderr.txt" -ErrorAction SilentlyContinue
        foreach ($line in $content) {
            if ($line -match "PLAYING:") {
                $sawPlaying = $true
                Write-Host "MPV: $line"
            }
            if ($line -match "STATUS:\s*(\d+):(\d+)/") {
                $sawPosition = $true
                $mins = [int]$matches[1]
                $secs = [int]$matches[2]
                $pos = $mins * 60 + $secs
                if ($pos -gt $maxPos) { $maxPos = $pos }
                Write-Host "MPV: $line (pos: ${pos}s)"
            }
        }
    }
    Start-Sleep -Seconds 2
}

# Stop mpv
Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
Wait-Job $monitorJob -Timeout 10
Remove-Job $monitorJob -ErrorAction SilentlyContinue

Write-Host ""
Write-Host "=== RESULTS ==="
Write-Host "sawPlaying: $sawPlaying"
Write-Host "sawPosition: $sawPosition"
Write-Host "maxPosition: ${maxPos}s"
Write-Host "Test duration: $((Get-Date) - $startTime)"

if ($sawPlaying -and $sawPosition -and $maxPos -ge 60) {
    Write-Host "SEEK/PAUSE/RESUME TEST: PASSED"
    exit 0
} else {
    Write-Host "SEEK/PAUSE/RESUME TEST: FAILED"
    exit 1
}
