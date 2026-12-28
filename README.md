<p align="center">
  <img src="data/icons/256.png" width="128" alt="博物 logo">
</p>

# 博物

由 Rust 编写的文件管理器，极速，秒开，支持作为 portal 的文件选择器后端。

![分栏视图](data/screenshots/columns.webp)

| 快速预览 | 图标视图 | 列表视图和预览侧栏 |
|---|---|---|
| ![快速预览](data/screenshots/quick.webp) | ![图标视图](data/screenshots/icons.webp) | ![列表视图和预览侧栏](data/screenshots/list.webp) |

- 图标、列表、分栏三种视图，分栏视图支持 vim 键位
- 按空格预览图片、动图、视频、音频、PDF、文本、Office 文档和压缩包，分栏视图里按 Tab
- 跟随 GTK 的颜色、图标和字体，有浅色和深色

## 安装

Arch Linux 可以从 AUR 安装 `bowu`（正式版）或 `bowu-git`（最新代码）：

```
yay -S bowu
```

## 设为文件选择器

以 niri 为例，复制系统的 portal 配置，再加一行。已经有这个文件的话只加那一行，其他桌面换成对应的文件名：

```
mkdir -p ~/.config/xdg-desktop-portal
cp /usr/share/xdg-desktop-portal/niri-portals.conf ~/.config/xdg-desktop-portal/
echo 'org.freedesktop.impl.portal.FileChooser=bowu;' >> ~/.config/xdg-desktop-portal/niri-portals.conf
systemctl --user restart xdg-desktop-portal
```

Firefox 还要在 `about:config` 里把 `widget.use-xdg-desktop-portal.file-picker` 设为 `1`。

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
