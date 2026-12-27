<p align="center">
  <img src="data/icons/256.png" width="128" alt="博物 logo">
</p>

# 博物

由 Rust 编写的文件管理器，极速，秒开，支持作为 portal 的文件选择器后端。

![博物 截图](screenshot.png)

## 命令行

```
bowu [选项] [位置…]
```

- 位置可以是文件夹、文件（打开所在文件夹并选中它）、`file://` 地址、`trash:///`、`recent:///`，或 `smb://`、`sftp://`、`mtp://`、`network:///` 等 gvfs 支持的地址。多个位置各开一个标签页，不给位置则恢复上次的标签页。
- `-q`、`--quit`：关闭所有博物窗口并记住标签页。还有文件操作没完成的窗口不会关闭。
- `-h`、`--help`：显示帮助。
- `-V`、`--version`：显示版本。

## 许可证

[MIT](LICENSE)
