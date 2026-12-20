# Prism Design 1.0.0 的依赖与素材

核对基线为 1.0.0 工作区内的包清单及随附许可证。PrismDesign 的 MIT 文本适用于自有内容。各第三方项目的声明以实际安装版本的许可证为准。

| 用途 | 直接依赖 | 本地核对结果 |
| --- | --- | --- |
| React 运行时 | react、react-dom 19.2.4 | MIT。宿主提供，组件包声明 peer 范围 |
| 二维码 | qrcode 1.5.4 | MIT。React 包声明依赖，使用时动态加载 |
| 桌面适配及模板 | @tauri-apps/api、@tauri-apps/cli 2.10.1 | Apache-2.0 OR MIT。模板另含 Cargo 清单与锁文件，未附带 Rust 依赖源码或二进制 |
| 构建工具 | Vite 7.3.1、TypeScript 5.9.3 | 分别为 MIT 和 Apache-2.0。模板声明开发依赖 |
| 文档图标 | lucide-react 0.563.0 | 随包 LICENSE 包含 Lucide 的 ISC 及 Feather 相关声明。文档站构建不随本批 npm 归档交付 |

库的 JS 构建将第三方包保留为外部依赖。CLI 交付自有组件和模板源码，不复制 node_modules、Rust target 或官网构建目录。以上清单没有覆盖各下游应用最终打包的所有间接依赖。

根 LICENSE 使用 PrismDesign contributors 署名。桌面模板的 `templates/desktop/src-tauri/icons/icon.png` 为 64 × 64 渐变占位图，随仓库初始版本 e9f5296 引入。请在分发自己的应用时换成项目图标。若另行部署官网或发布原生应用，须按实际产物重新检查图标、字体和依赖。

## 1.1.0 本地扩展

| 包 | 当前锁文件对应的直接依赖 | 分发说明 |
|---|---|---|
| pdf-viewer | pdfjs-dist 5.7.284，Apache-2.0 | JS 引擎与随包复制的 Worker 使用相同的精确版本。构建同步带入 PDFJS-LICENSE |
| markdown | react-markdown 10.1.0、remark-gfm 4.0.1，MIT | 外部依赖 |
| rich-text | @tiptap/core、starter-kit、pm 3.35.2，MIT | 外部依赖 |
| spreadsheet | JSZip 3.10.2，MIT 或 GPL-3.0-or-later。Papa Parse 5.7.2，MIT | 两者为外部依赖。ExcelJS 4.4.0 仅用于测试生成和复核工作簿 |
| code-editor | CodeMirror 6 及命令、状态、视图与语言模块，MIT | 语言按需加载 |
| terminal | @xterm/xterm 6.0.0、addon-fit 0.11.0、addon-web-links 0.12.0，MIT | 样式入口引用 xterm CSS，引擎在挂载后加载 |
| grid、image-editor、media | React 19 由宿主提供 | 无额外运行时库 |

音视频示例使用自制和弦和波形。官网构建在 licenses.txt 记录参与打包的模块。PDF Worker 属于单独复制的资源，另附 PDF.js 的许可文本。
