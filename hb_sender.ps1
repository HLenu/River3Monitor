<#
市电心跳发送端（Windows 版，放到「插在市电墙上」的电脑上跑）

用法：
    powershell -ExecutionPolicy Bypass -File .\hb_sender.ps1 -Server 192.168.1.100
    powershell -ExecutionPolicy Bypass -File .\hb_sender.ps1 -Server 192.168.1.100 -Port 9999 -Interval 1
    powershell -ExecutionPolicy Bypass -File .\hb_sender.ps1 -Server 192.168.1.100 -Test

说明：这台电脑必须插在市电上（不是在睿3 上），市电断了它就没电、心跳自然停止。
#>

param(
    # 注意：不能用 -Host 这个名字，PowerShell 里 $Host 是内置只读变量
    [Parameter(Mandatory = $true)][string]$Server,
    [int]$Port = 9999,
    [double]$Interval = 1,
    [switch]$Test
)

$ErrorActionPreference = "Stop"
$client = New-Object System.Net.Sockets.UdpClient
$target = [System.Net.IPEndPoint]::new([System.Net.IPAddress]::Parse($Server), $Port)
$sent = 0

Write-Host "开始向 ${Server}:${Port} 每 $Interval 秒发一个心跳（Ctrl+C 停止）"
try {
    while ($true) {
        $payload = [System.Text.Encoding]::ASCII.GetBytes("hb $([DateTimeOffset]::UtcNow.ToUnixTimeMilliseconds())")
        [void]$client.Send($payload, $payload.Length, $target)
        $sent++
        if ($sent % 30 -eq 0) { Write-Host "已发送 $sent 个心跳" }
        if ($Test -and $sent -ge 10) { break }
        Start-Sleep -Milliseconds ([int]($Interval * 1000))
    }
} finally {
    $client.Close()
    Write-Host "结束，共发送 $sent 个心跳。"
}
