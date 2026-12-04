# 阶段 3 人工验证清单

1. **`context.currentFolder()`**：打开资源管理器进入某目录 → 唤起插件调用 `context.currentFolder()` → 返回该目录；切到记事本再调用 → 返回 `null`；调用期间 Slint 搜索框不卡顿。
2. **`context.currentBrowserUrl()`**：浏览器打开 `https://example.com/docs?token=secret#top` → 唤起插件调用 `context.currentBrowserUrl()` → 只返回 `https://example.com/docs`。
3. **`files.trash`**：对临时文件调用 `files.trash(path)` → 文件进入回收站（不是永久删除）。
