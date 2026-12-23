# Навигация не работает в неактивной `#ifdef`-ветке и `references` для `ItemBase.Cast` пуст

- **Дата**: 2026-12-23
- **Источник**: `dayz-devaliada`, `src/mods/OneShotDevaliada/4_World/OSD_KillHook.c:25` (файл целиком под `#ifdef SERVER`), оркестратор/пользователь
- **Команда LSP**: `hover` / `goto` / `references` при активном профиле `client`
- **Severity**: improvement (навигация; диагностика не затронута)

## Симптом

В `OSD_KillHook.c:25` (`killerWeapon = ItemBase.Cast(killerEntity);`) в редакторе с
`"enforceScriptLsp.activeProfile": "client"`:

- click по `killerEntity` → пусто (hover/goto/references);
- click по `ItemBase.Cast` → пусто (при этом `ItemBase` находится через глобальный индекс);
- при переключении профиля на `server` навигация работает, но `references` на `ItemBase.Cast`
  всё равно возвращает `(no references found)`.

## Причина

1. **Неактивная `#ifdef`-ветка.** `analyze_document_impl` лексил/парсил/анализировал документ
   только с defines активного профиля (`Backend::defines_for_uri`). Файл под `#ifdef SERVER`
   при `active_profile="client"` давал пустые `doc.program`/`doc.symbol_table` — локальные
   переменные и `member access` резолвить было нечем. Индекс при этом строился lenient-union
   по обоим профилям, поэтому глобальный класс `ItemBase` находился, а всё остальное — нет.
2. **Неявный корень `Class`.** `resolve_member_identity` → `find_declaring_class` искал член
   только по `class_parents` (`ItemBase → …`). `Class` — неявный корень Enforce-классов и в
   `class_parents` не записан, поэтому `Cast`/`CastTo`/`ToString` не получали identity
   `m:Class:<member>` и не попадали в `by_identity` (при этом hover резолвил `Cast` по
   `class_members["Class"]`).

## Что сделано (2026-12-23)

| Что | Реализация |
|---|---|
| Альтернативный профиль для навигации | `src/lsp.rs`: `DocumentData.alternate: Option<Box<DocumentData>>`; в `analyze_document_impl` alt-набор ищется через `defines_sets_for_uri(uri, all_workspaces)`, а alt строится только если `has_preprocessor_directives(text)` и `mentions_any_define(text, active Δ alt)` (`alternate_profile_needed`; `has_preprocessor_directives`/`mentions_any_define` стали `pub(crate)` в `src/index.rs`). `build_alternate_document`/`analyzer_for_document`, ошибки и диагностики alt игнорируются (диагностика/publication — строго активный профиль). |
| Выбор представления по позиции | `coverage_rank` / `alternate_preferred` / `nav_doc_variants`: alt первым, если его innermost-объявление конкретнее (`метод/функция/поле = 2 > класс/enum/typedef/переменная = 1`; `None < Some`), иначе active первым; оба варианта — fallback. Это корректно для неактивной ветки внутри общего класса (active даёт только класс, alt — метод). `references`/`prepare_call_hierarchy` принимают первого кандидата, у которого identity даёт непустые locations / реальное объявление callable (фиктивный `l:uri:0:name` из `resolve_bare_identity` не блокирует alt). `hover`, `goto_definition`, `references`, `prepare_call_hierarchy`, `goto_implementation`, `goto_type_definition`, `completion`, `signature_help` перебирают кандидатов; `document_symbols`, `folding_range`, `semantic_tokens`, `inlay_hint` объединяют active+alt с дедупликацией (`document_symbols_for_doc`, `folding_ranges_for_doc`, `raw_semantic_tokens_for_doc`, `inlay_hints_for_doc`). `rename`/`prepare_rename` остаются строго по активному профилю. |
| `references` для `Class.Cast` | `src/index.rs`: в `find_declaring_class` fallback на неявный корень `Class` (если член объявлен в `ctx.class_members["Class"]`; явные предки/собственные члены имеют приоритет; без `class Class` в индексе поведение прежнее). `src/lsp.rs`: `collect_identity_declaration_spans_with_modded` при `include_modded_chain` включает объявления `m:Class:<member>` из dependency-корней (в т.ч. ванильный `enscript.c`); strict-режим rename не менялся. |
| Тесты | Rust: 405 passed, 0 failed, 1 ignored (+5 unit-тестов `src/lsp.rs`: `#ifdef SERVER` в client-профиле, client-only в server-профиле, `#ifdef/#else` выбор ветки по позиции, fallback `document_symbols`, alt не хранит diagnostics; +5 `src/index.rs`: `ItemBase.Cast`/`instance.Cast`/`this.ToString` → `m:Class:*`, приоритет явного родителя, отсутствие `Class`; после ревью +3: `alternate_profile_needed` гейт, общий класс + `#ifdef SERVER`-метод (ранг alt, `references`/completion/hover/goto/call hierarchy), объединение outline/folding/tokens/hints без дублей). |
| E2E | `--profile client` на `OSD_KillHook.c`: hover `killerEntity` → `(variable) killerEntity: EntityAI`, goto → `:9:3`, references → 7 локаций; hover/goto `ItemBase.Cast` → `enscript.c:94:15`, references → 551 ссылка (включая объявление); diagnostics client 0/0. `--profile server` — то же + `killerEntity` 7 refs. Client-only `#ifndef SERVER` файл (`devaliadaammohud/.../WeaponBase.c`) в `--profile server`: hover/goto в неактивной ветке работают. Производительность: `alternate` строится только при `#if` + разных defines (`OSD_KillHook.c` — `alternate_ms` ~0.6 ms, файл без `#if` — `alternate: false`). Регресс old-vs-new diagnostics по `dayz-devaliada`, `dayz-devaliada-exp`, `botorama`, `@AutoCarMod` (902 `.c` × client/server): added 0, removed 0, init-время в пределах ±11%. |
