# Reindex `modded class` теряет родителя базового класса (`class_parents`) → ложные ошибки при startup

- **Дата**: 2026-12-23
- **Источник**: проверка на `dayz-devaliada` (`OSD_QuestBotNpc.c:26`), оркестратор
- **Команда LSP**: `diagnostics` (startup с открытым файлом до готовности индекса)
- **Severity**: improvement (ложные ERROR; не регресс F1–F5 — `remove_file` с `9d50fce` + modded `class_parents` с `b08d236`)

## Симптом

При открытом `src/mods/OneShotDevaliada/4_World/OSD_QuestBotNpc.c` (в нём `modded class eAIBase`, `modded class ExpansionNPCBase`, `modded class ExpansionStaticObjectBase`) редактор после старта показывает 6 ложных ошибок:

```
ERROR 26: Incompatible parameter 'ent' (expected 'EntityAI', got 'eAIBase')
ERROR 65: Incompatible parameter 'ent' (expected 'EntityAI', got 'ExpansionNPCBase')
ERROR 101/111: Incompatible parameter 'ent' (expected 'EntityAI', got 'ExpansionStaticObjectBase')
ERROR 107: Undefined member 'EEInit' on type 'Class' (exists on derived class 'ExpansionStaticObjectBase')
ERROR 117: Undefined member 'EEDelete' on type 'Class' (exists on derived class 'ExpansionNPCBase')
```
Обычный `lsp_query diagnostics` (индекс уже готов) даёт `0/0` — баг проявляется, когда `didOpen` обрабатывается как pending-edit **до** сборки `GlobalEnvironment` (в логе сервера: `startup.ready: pending_edits: 1`, затем `doc.analyze errors: 6`).

## Причина

1. `SymbolIndex::remove_file(uri)` удалял `class_parents[name]` целиком для каждого класса, объявленного в файле, включая `modded class eAIBase` — родитель `PlayerBase` из базового Expansion-файла (`class eAIBase: PlayerBase`) терялся.
2. Повторная индексация modded-файла без `extends` делала `class_parents.entry("eAIBase").or_insert(None)` — запись создавалась с `None`.
3. `GlobalEnvironment` строился из испорченного `class_parents` (для единственного plain-объявления `environment_with_preferred_module` не пересчитывает parent из `class_decl_parents`) → `eAIBase`/`ExpansionNPCBase`/`ExpansionStaticObjectBase` перестают быть наследниками `EntityAI`.

## Ожидание

- `remove_file`/reindex одного файла не должен терять `class_parents`/`class_template_params`/`type_aliases`, объявленные в других файлах;
- `modded class X` без `extends` не затирает parent базового `class X : Parent`;
- startup с открытым modded-файлом даёт те же диагностики, что и после полной индексации.

## Что сделано (2026-12-23)

| Что | Реализация (`src/index.rs`) |
|---|---|
| Per-name/per-uri учёт объявлений | in-memory `class_ops_by_name` (`ClassOpEntry { uri, op }`), `template_params_by_name`, `type_aliases_by_name` + reverse-индексы по URI; заполняются из `FileIndexData.class_parent_ops`/`class_template_params`/`type_aliases` (уже в кэше v5; `FORMAT_VERSION` не менялся). |
| Пересчёт вместо удаления | `recompute_class_parent`/`recompute_template_params`/`recompute_type_alias` сворачивают оставшиеся записи в детерминированном порядке (по URI) по правилам `apply_file_data`: `modded` без `extends` — `or_insert(None)`, plain/явный `extends` — перезапись, `Alias` — `or_insert(Some)`. `remove_file` и `apply_file_data` (идемпотентно для того же URI) пересчитывают затронутые имена; при отсутствии записей ключ удаляется. `class_decl_parents` чужих файлов сохраняются. |
| Тесты | `src/index.rs` (`class_parent_recompute_tests`): главный репро (`eAIBase: PlayerBase` + modded reindex), несколько modded + explicit `extends`, удаление plain base, duplicate plain classes, `class_template_params`/`type_aliases`, очистка in-memory карт при remove/reindex. Rust: 392 passed (+6). |
| E2E | Startup-репро (didOpen до готовности индекса) на `OSD_QuestBotNpc.c`: 0 diagnostics (было 6); обычный `diagnostics` — 0/0. |
