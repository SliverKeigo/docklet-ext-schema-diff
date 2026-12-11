# docklet-ext-schema-diff

[Docklet](https://github.com/SliverKeigo/docklet-app) 的可选 **表结构对比（Schema Diff）** 扩展（纯 Rust 实现，零运行期依赖）。

## 功能

- 跨连接或跨模式对比源表与目标表的列类型、可空性、默认值、注释与索引差异。
- 生成 Oracle、PostgreSQL、MySQL / MariaDB、SQLite 四方言迁移 SQL（严格先 `DROP INDEX` 再 `CREATE INDEX` 避免同名冲突，保留函数/表达式索引）。
- 可选是否包含 `DROP COLUMN / DROP INDEX` 语句，支持一键在 Docklet 新建查询中审阅后执行。

## 本地构建与安装

```sh
cargo build --release
mkdir -p dist/schema-diff
cp target/release/docklet-ext-schema-diff manifest.json dist/schema-diff/
```

然后在 Docklet 中打开 **设置 → 扩展 → 从本地目录安装…**，选择 `dist/schema-diff` 目录即可启用。

## License

[MIT](./LICENSE)
