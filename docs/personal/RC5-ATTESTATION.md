# RC5 公开下载文件的独立签名

[Windows 预发布版](https://github.com/HLenu/River3Monitor/releases/tag/v3.1.0-rc.5)原有文件保持不变。这里定义的是一份 GitHub Actions 使用 Sigstore 签署的 in-toto 声明。签名保存在 [GitHub Attestations](https://github.com/HLenu/River3Monitor/attestations)，不会写入 EXE。

## 在 Windows 上验签

使用已登录的 [GitHub CLI](https://cli.github.com/)，在下载目录中执行以下 PowerShell 命令。只下载了一个文件时，把第一行改为对应的文件名。验签不会运行下载的程序。

```powershell
$files = @('River3Monitor-3.1.0-rc.5-setup.exe', 'river3-v3-windows-x86_64.zip', 'SHA256SUMS.txt')
foreach ($file in $files) {
    gh attestation verify $file --repo HLenu/River3Monitor `
      --signer-workflow HLenu/River3Monitor/.github/workflows/v3-rust.yml `
      --source-ref refs/heads/sign/rc5-downloads --deny-self-hosted-runners `
      --predicate-type 'https://github.com/HLenu/River3Monitor/blob/sign/rc5-downloads/docs/personal/RC5-ATTESTATION.md'
    if ($LASTEXITCODE -ne 0) { throw "未能验签，请先核对文件和网络连接。$file" }
}
```

可另加 `--source-digest` 和签名工作流所在提交的完整 SHA，以限定具体签名版本。这个值与下述应用源码提交不同。更多参数见 [GitHub CLI 验签说明](https://cli.github.com/manual/gh_attestation_verify)。

## 声明范围

这份声明只覆盖下列三个公开下载文件。GitHub 自动生成的源码压缩包不在范围内。

| 文件 | 字节数 | SHA-256 |
| --- | ---: | --- |
| river3-v3-windows-x86_64.zip | 21438194 | `6f1a758411843c9bd0691623e97c14ff437447f72a9dadc9f1ba9a6b4652a1ca` |
| River3Monitor-3.1.0-rc.5-setup.exe | 16261578 | `d31e7bf20f897b71d75d74a56f48327f26889c47fe8324a6594a0b5f427f5f20` |
| SHA256SUMS.txt | 198 | `c3e96438c9580c081587e84c4c6ae12f8c55f3bfb6278de724f9b35fe114819a` |

声明类型 URI 是本页面的链接 `https://github.com/HLenu/River3Monitor/blob/sign/rc5-downloads/docs/personal/RC5-ATTESTATION.md`。每个 subject 记录文件名和 SHA-256。predicate 中的 repository、releaseId、releaseTag、releaseCommit、prerelease 分别对应项目、发行记录、标签、标签目标提交和预发布标记。assets 给出各附件的文件名、编号和大小。scope 说明验证范围。

签名任务从 479419753 号预发布记录下载文件，核对标签 `v3.1.0-rc.5` 指向 `7db7ae4b958a674aa7a379815983b87547f3b710`。它还会核对附件元数据、文件字节及两条校验记录，发现差异时停止。

签名只说明工作流核对过这些现有文件。它没有重新构建应用，不能证明构建来源、软件安全性或 Windows 发布者身份。RC5 未进行 Authenticode 签名，先前开发测试程序的 360 告警仍待独立复核。
