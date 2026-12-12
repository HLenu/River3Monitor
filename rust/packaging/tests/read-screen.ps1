# Read only the captured window PNGs; the built-in Windows OCR engine runs locally.
param([Parameter(Mandatory)][string]$Directory,[string]$Pattern='*.png')
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding=[Text.Encoding]::UTF8
Add-Type -AssemblyName System.Runtime.WindowsRuntime
$null=[Windows.Media.Ocr.OcrEngine,Windows.Foundation,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.BitmapDecoder,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null=[Windows.Graphics.Imaging.SoftwareBitmap,Windows.Graphics.Imaging,ContentType=WindowsRuntime]
$null=[Windows.Storage.StorageFile,Windows.Storage,ContentType=WindowsRuntime]
$null=[Windows.Storage.Streams.IRandomAccessStream,Windows.Storage.Streams,ContentType=WindowsRuntime]
$null=[Windows.Media.Ocr.OcrResult,Windows.Foundation,ContentType=WindowsRuntime]
$script:waiter=[System.WindowsRuntimeSystemExtensions].GetMethods() | Where-Object { $_.Name -eq 'AsTask' -and $_.GetParameters().Count -eq 1 -and $_.GetParameters()[0].ParameterType.Name -eq 'IAsyncOperation'+[char]96+'1' } | Select-Object -First 1
function Wait-River3Recognition($operation,[type]$type) {
 $t=$script:waiter.MakeGenericMethod($type).Invoke($null,@($operation))
 $t.GetAwaiter().GetResult()
}
$ocr=[Windows.Media.Ocr.OcrEngine]::TryCreateFromUserProfileLanguages()
if (-not $ocr) {throw 'Local OCR not installed'}
foreach ($entry in Get-ChildItem -LiteralPath $Directory -File -Filter $Pattern) {
 if($entry.Extension -cne '.png'){continue}
 $file=Wait-River3Recognition ([Windows.Storage.StorageFile]::GetFileFromPathAsync($entry.FullName)) ([Windows.Storage.StorageFile])
 $stream=Wait-River3Recognition ($file.OpenAsync([Windows.Storage.FileAccessMode]::Read)) ([Windows.Storage.Streams.IRandomAccessStream])
 try {
  $dec=Wait-River3Recognition ([Windows.Graphics.Imaging.BitmapDecoder]::CreateAsync($stream)) ([Windows.Graphics.Imaging.BitmapDecoder])
  $bm=Wait-River3Recognition ($dec.GetSoftwareBitmapAsync()) ([Windows.Graphics.Imaging.SoftwareBitmap])
  try{
   $raw=Wait-River3Recognition ($ocr.RecognizeAsync($bm)) ([Windows.Media.Ocr.OcrResult])
   $val=$raw.Text -replace '\s+',''
   Write-Output ($entry.BaseName+'|'+$val)
  } finally {$bm.Dispose()}
 } finally {$stream.Dispose()}
}
