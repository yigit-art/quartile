# Quartile

**一种编译型数据语言，会在运行脚本前用真实数据检查脚本。**

[English](README.md) | [Türkçe](README.tr.md)

> [!WARNING]
> Quartile 仍处于 pre-alpha 阶段，语言会继续变化，不适合重要生产任务。

![运行脚本时，Quartile 发现部分行缺少折扣，于是在执行前停止。修改脚本后，图表随即出现。](docs/demo.svg)

Quartile 会先检查 CSV 数据的列、类型和缺失值，再编译脚本。拼写错误的列名、混合类型和未处理的缺失值会在执行前报告，避免长任务运行到一半才失败。

```quartile
load "people.csv"
    |> where age > 30
    |> show
```

## 安装与运行

也可以直接在[浏览器中试用](https://yigit-art.github.io/quartile/)。在 Linux 或 macOS 上安装：

```sh
curl -fsSL https://raw.githubusercontent.com/yigit-art/quartile/main/install.sh | sh
quartile new hello && cd hello
quartile run main.qtl
```

在 PowerShell 中安装：

```powershell
irm https://raw.githubusercontent.com/yigit-art/quartile/main/install.ps1 | iex
```

## 主要特性

- 原生代码编译，行级处理会融合为循环并利用多核。
- `quartile run --trace` 显示每个过滤和连接步骤保留的行数。
- `quartile inspect file.csv` 检查缺失值、重复值、异常数字和文本数字。
- 支持 CSV、Excel、JSON 和 Parquet，`save` 可以写出结果。
- `quartile build report.qtl` 生成无需安装 Quartile 的可执行文件。
- `quartile.run(script, orders=df)` 可以接收 pandas 或 Polars 表格。
- `bars`、`histogram` 和 `plot` 支持终端图表或 SVG 输出。
- 在脚本中写 `test` 块，并用 `quartile test` 运行。

完整指南见 [English README](README.md)、[教程](https://yigit-art.github.io/quartile/learn.html) 和 [贡献指南](CONTRIBUTING.md)。中文页面会随着英文 README 的结构继续维护。
