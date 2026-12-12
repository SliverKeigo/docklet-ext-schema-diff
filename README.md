# docklet-ext-schema-diff

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选 **表结构对比（Schema Diff）** 扩展（纯 Rust 实现，零运行期依赖，单文件 < 500 KB）。预编译发布覆盖 macOS（`arm64` / `x64`）、Linux（`x64`）与 Windows（`x64`）。

## 功能特性

- **跨库 / 跨模式表对比**（表右键 →「表结构对比…」或 `⌘P`）：逐一比对源表与目标表的列类型、可空性、默认值、注释与索引差异，输出结构化差异报告。
- **五方言迁移 SQL**：自动生成 Oracle、PostgreSQL、MySQL / MariaDB、SQL Server、SQLite 目标方言迁移脚本，严格按先 `DROP INDEX` 再 `CREATE INDEX` 的顺序避免同名冲突，完整保留函数 / 表达式索引与表/列注释。
- **安全可控**：支持勾选是否包含 `DROP COLUMN / DROP INDEX` 删除语句；生成的 SQL 不会直接执行，支持一键在 Docklet 新建查询中审阅后再运行，并可导出 `.sql` 文件。

## 安装

在 Docklet 的 **设置 → 扩展** 中找到「表结构对比 (Schema Diff)」点击手动安装即可（永不静默自动下载），或本地构建后选择 **从本地目录安装…**。

## 本地开发与测试

```sh
cargo test
cargo build --release
mkdir -p dist/schema-diff
cp target/release/docklet-ext-schema-diff manifest.json dist/schema-diff/
```

## 发布

同步更新 `Cargo.toml` 与 `manifest.json` 中的 `version`，推送后打 tag `v<version>`。GitHub Actions 会交叉构建四平台安装包并连同 `extension.json` 发布到 Releases。

## License

[MIT](./LICENSE)
