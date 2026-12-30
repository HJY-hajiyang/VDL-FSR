# 启动器配置目录与 VODKA 冲突（一个可选建议）

> 这一页只讨论一件事：`launcher/src-tauri/tauri.conf.json` 里的 `identifier`。
> 它是可选建议，是否采纳由维护者决定；不影响核心渲染、手柄、NR 等任何功能。

## 现象

当前 VDL-FSR 启动器的 bundle identifier 是 `app.skuza.vodka`（沿用自 VODKA）。Windows 上 Tauri 会按这个值决定配置目录，所以：

- VDL-FSR 启动器 → `%APPDATA%\app.skuza.vodka`
- VODKA 启动器 → 也是 `%APPDATA%\app.skuza.vodka`

两边共用同一份 `launcher-config.json`、同一个 `logs\`、同一个 `webview\`。于是：

1. 先开 VDL 把核心指到 `vdl-fsr.exe`、数据/缓存指到 `VDL-FSR\data|cache`；
2. 再开 VODKA，它读到的是 VDL 的路径，玩家改一下、写回；
3. 下次打开 VDL，路径又变成了 `vodka.exe`。

表现为“每次开哪个都得重设核心/数据/缓存”，实际是后写入的一方覆盖。

## 我们的做法（在 fork 里已验证）

把 identifier 改成自己的值：

```json
"identifier": "app.vdl.fsr"
```

结果：VDL 启动器读写 `%APPDATA%\app.vdl.fsr`（配置、`logs\`、`webview\` 全部独立），VODKA 继续用 `app.skuza.vodka`，两个启动器可以同时安装、互不覆盖。已在实机验证：新目录会自动创建，原有路径设置可原样保留。

## 若要采纳，需要配的迁移

1. 改 `launcher/src-tauri/tauri.conf.json` 的一行 identifier，重新出包。
2. 首次启动会在新目录生成**空配置**，玩家需要重新指一次核心、数据、缓存；或者把旧的 `%APPDATA%\app.skuza.vodka\launcher-config.json` 拷到新目录、按需改路径（我们本机就是这么做的）。
3. `logs\` 与 WebView2 缓存也随之前移，旧目录可以留着或删掉。
4. 因为会改变所有现有用户的配置位置，属于一次性破坏性变更，建议在 release 说明里写清楚迁移步骤，或在启动器首次运行时做一次“从旧目录导入配置”。

## 不采纳也没关系

如果认为“VDL-FSR 不会和 VODKA 同时装”是常态，那共用目录可以接受，这一页就当记录用；我们 fork 里那一行改动只影响自己的构建，不会反向进入上游。
