# Предложение по `workspace/symbol` и CLI `symbols`: scope/class-фильтры, project-first ранжирование и пояснение семантики

- **Дата**: 2026-12-23
- **Источник**: LSP-исследование по `OneShotDevaliada`/`tR_Custom` (`dayz-devaliada`), оркестратор
- **Команда LSP**: `symbols Check`, `symbols OSD_ObjectiveDispatch.Check`, `references` (сверка identity)
- **Severity**: improvement / UX (семантика `workspace/symbol` корректна; проблема — ранжирование, отсутствие фильтров и неочевидность выдачи на монорепо)
- **План решения**: [`docs/plans/workspace-symbols-scope-and-class-hierarchy.md`](../docs/plans/workspace-symbols-scope-and-class-hierarchy.md) (visibility scope через `requiredAddons`, дубликаты plain-классов, `Class.Method`/иерархия, `workspace/symbol`/CLI, M1–M4)

## Симптом

При исследовании существующего кода для поиска объявления метода `Check`:

```bash
lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --json symbols Check
```

получено **200 символов** (ровно `WORKSPACE_SYMBOL_LIMIT = 200`, `src/lsp.rs:3677`):

- только **8 exact-совпадений** имени `Check`; остальные 192 — substring-совпадения
  (`CHECK_BACKWARD_OK`, `CHECK_EVERY_N_STEP`, `CHECK_LEFT_BLOCKED` и т.п.);
- проектное `OSD_ObjectiveDispatch.Check` (`src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:35:14`)
  идёт на позиции **5** — после пяти exact-совпадений из dependency roots
  (`JMPermission.Check`, `ExpansionZone.Check`, `ExpansionZoneCircle.Check`,
  `ExpansionZoneCylinder.Check`, `ExpansionZonePolygon.Check`);
- запрос по классу `symbols OSD_ObjectiveDispatch.Check` возвращает **пустой результат**:
  `workspace_symbols` ищет только по `sym.name`, но не по `containerName + "." + name`;
- в монорепо под root лежит несколько модулей со своими `config.cpp` (включая
  `src/mods/OneShot/...`), поэтому в выдачу попадают символы других модулей — это не
  «устаревший индекс», но без scope-фильтра мешает работе с текущим модом;
- `--limit` в CLI режет уже полученный сервером список после его cap 200, поэтому при
  широком запросе проектные совпадения можно не увидеть, если они не попали в первые 200.

## Анализ: что здесь НЕ дефект

`workspace/symbol` по спецификации LSP — глобальный поиск символов по имени: у запроса нет
ни файла, ни позиции, ни класса-получателя. `workspace_symbols` (`src/lsp.rs:2224`) обходит
`index.by_name`, фильтрует по `name.contains(query)` и возвращает `containerName` вместе с
локацией; это задокументировано в `README.md` («Workspace Symbols — case-insensitive search
over project + dependency symbols with prefix/substring/exact ranking, capped at 200»).

Поэтому возврат `Check` из `JMPermission`/`ExpansionZone`/`OSD_ObjectiveDispatch` **не
является нарушением наследования или резолва**: фильтровать в `workspace/symbol` по
родительским/дочерним классам по умолчанию нельзя — иначе в Ctrl+T нельзя будет найти
метод по имени, не зная точно его контейнер.

Правило «только класс-родитель/иерархия, не неродственный класс» относится к разрешению
члена с контекстом (`hover`/`goto`/`references`/`implementation`). Там всё корректно:
`references` на `OSD_ObjectiveDispatch.Check` (`OSD_ObjectiveDispatch.c:35:14`) даёт
`resolved: (method) Check(PlayerBase player, OSD_ObjectiveToComplete cond, ...)` и
**5 ссылок** без чужих классов.

## Что действительно стоит исправить/добавить

1. **Project-first ранжирование в `workspace_symbols`**
   - в `src/lsp.rs:2284` сортировка идёт по `(rank, lower_name, name, uri, line, col)`;
     при равном `rank`/имени побеждает лексикографический URI — dependency-пути
     (`DayZ-CommunityOnlineTools`, `DayZ-Expansion-Scripts`) оказываются раньше проектного
     (`dayz-devaliada`);
   - предлагается при равном качестве совпадения (exact/prefix/substring) ставить символы
     из `root` (проектные модули) выше символов из `dependencyRoots`; внутри групп —
     сохранить детерминированную сортировку;
   - полезно также различать origin в выводе CLI (`[project]`/`[dep]` или модуль из `config.cpp`)
     и учитывать это до срабатывания cap 200.
2. **Фильтры CLI `lsp_query.py symbols`** (сейчас их нет, `lsp_query.py` только передаёт
   `{"query": query}`):
   - `--scope root|deps|all` (или `--project-only`) — фильтр по origin; это закрывает
     монорепо-шум и dependency-шум;
   - `--class`/`--container NAME` — фильтр по `containerName`;
   - `--exact` — только точное имя (не тащить `CHECK_*` в `symbols Check`);
   - `--kind method|class|field|...` (опционально);
   - поддержка `Class.Method`: `symbols OSD_ObjectiveDispatch.Check` должен находить
     метод именно этого класса; при желании — с раскрытием базового класса/`modded`-цепочки
     (это и есть ожидаемое «из родителя можно, из неродственного — нет» для явного
     class-qualified запроса). Для обычного `workspace/symbol` без класса поведение
     остаётся глобальным.
3. **Cap и `--limit`:** cap 200 применять после project-first ранжирования (или позволить
   CLI запросить/отфильтровать больше через scope/class до обрезки). Иначе scope-фильтр,
   сделанный только на клиенте после ответа, может не увидеть проектные символы, не
   попавшие в первые 200.
4. **Уточнить документацию/скилл:** явно описать, что `symbols` — глобальный поиск по
   имени, а не member lookup; для члена класса использовать `document-symbols` +
   `references`/`hover`/`goto` с проверкой `resolved:`; после добавления `--class`/`Class.Method`
   — использовать их. В `lsp-investigation` это уже отражено (см. обновление скилла).

## Критерии приёмки

- `symbols Check` в `dayz-devaliada`: exact project `OSD_ObjectiveDispatch.Check` выше
  exact-совпадений из dependency roots (или как минимум `--scope root`/`--class` даёт
  только нужный класс).
- `symbols OSD_ObjectiveDispatch.Check` (или эквивалент с `--class`) возвращает
  `OSD_ObjectiveDispatch.Check` (и modded-цепочку, если она поддержана), не возвращает
  `JMPermission.Check`/`ExpansionZone.Check`.
- `symbols Check --exact` не возвращает `CHECK_*`-константы.
- `symbols Check --scope root` не возвращает зависимости; `--scope deps` — только их.
- Обычный `workspace/symbol` (`symbols Check` без фильтров) по-прежнему глобальный —
  unrelated-классы в нём допустимы, это не регресс семантики LSP.
- `references` по `OSD_ObjectiveDispatch.Check` остаётся identity-scoped (`resolved:` +
  только реальные ссылки).

## Что сделано (2026-12-23)

| Что | Реализация |
|---|---|
| Scope видимости (input/reverse/global) | `src/workspace.rs`: `ModuleScope`, `module_closure`, `reverse_dependent_modules`, `input_scope_for_path` (ближайший `config.cpp` + транзитивные `requiredAddons` + `dependencyRoots`, fallback полный scope вне config), `reverse_scope_for_module`, `reverse_scope_for_dependency_root`, `symbol_query_scope_for_module` (closure ∪ зависимые), `global_scope`, `scope_contains_*`, `is_dependency_path`, `module_display_name`/`module_matches_name` (`--module`). |
| Профильная видимость (client/server) | `src/index.rs` + `src/cache.rs` v6: `PROFILE_CLIENT/SERVER/BOTH`, маски у `IndexedSymbol`/`IndexedUsage`/`class_parent_ops`/`class_decl_parents`, `by_identity_profiles`, `index_text_multi_profiles`, per-profile `class_parents` (пересчёт при remove/reindex), `ScopeView`, `lookup_in_scope`, `class_parent_in_scope`, `class_decl_is_modded_in_profile`, scoped `resolve_usage_identity`. Неактивные `#ifdef`-ветки не участвуют в parents/members/резолве; alt-документ использует противоположный профиль. |
| Scope-aware окружение и навигация | `src/semantic.rs`/`src/index.rs`/`src/lsp.rs`: layered `GlobalEnvironment` — общий dependency-base per profile (`Arc`) + маленький project-overlay на scope (маска перекрытых plain-классов, accessor-методы semantic); env cache: base once per profile + overlays LRU 16 по `(module, profile)`; reanalysis открытых документов сортируется по модулю, устаревший debounced reindex делает early-abort; scoped occurrences (`identity_occurrences_in_scope_with_view`/`usages_for_identity_in_scope_with_view`) резолвятся в query scope+profile через `by_usage`/переиспользуемый `ScopeView`, а не из глобального `by_identity` (legacy, только тесты; `ensure_identities`/`resolve_identities` убраны из LSP/build); masked-классы сохраняют разрешённые dependency `modded`-члены; input scope для hover/goto/type-definition/completion/signature/inlay; union input+reverse scope для `references`/`implementation`/call hierarchy/`rename` (база `OneShotDevaliada` ↔ зависимый `tR_Custom` сохраняется; unrelated sibling исключён; dependency symbols не редактируются); `rename` dry-run правит base+`tR_Custom`; dependency-root usages по-прежнему только с `indexDependencyUsages`. |
| ERROR дубликатов plain-классов | `duplicate_class_diagnostics` в `analyze_document_impl`: project+project → ERROR на обоих объявлениях (`Duplicate plain class 'X': also declared at path:line (module)`); project+dependency → только на проектном; dependency+dependency → нет; `modded` и взаимоисключающие `#ifdef`-ветки не дубли; нескомпилированный файл вне config — без шума. |
| `Class.Method` / `--class` / `--container` | `src/index.rs` M2: `resolve_class_name_in_scope`, `class_chain_in_scope` (A → предки по effective `extends` → неявный `Class`; для `Class` — только сам `Class`), `class_member_hierarchy_hits` (`origin|parent × inherit|modded`, plain раньше modded, от ближайшего предка; вниз не идёт), `class_declaring_modules`. `--container` — строгий exact `containerName` без иерархии; `--class`+`--container` → ошибка; `--module` сужает. |
| `workspace/symbol` + custom-команда | `src/lsp.rs`: `WorkspaceSymbolQuery` (query/scope/class/container/module/exact/kind/limit), движок с project-first ранжированием `(match_quality, origin_rank, lower_name, name, uri, pos)`, cap 200 после фильтров/ранжирования, `Class.Method`, per-module scope для дубликатов класса, hint для пустого class-qualified; `--class`/`--container`/`--module`/`--scope`/`--exact`/`--kind`/`--limit`; **стандартный `workspace/symbol` возвращает только `SymbolInformation[]`**; `workspace/executeCommand` `enforceScriptLsp.workspaceSymbols` возвращает `{symbols: [...origin/module/relation/declaration], hint}` (null-поля присутствуют), валидация типов/enum/limit (max 1000, 0=200). |
| CLI `tools/lsp_query.py` | Флаги `--scope {all,root,deps}`, `--class`, `--container`, `--module`, `--exact`, `--kind`, `--limit`; custom-команда при любом расширенном флаге **или** dotted `Class.Method` (иначе голый `symbols` — стандартный `workspace/symbol`); fallback на стандартный запрос с клиентской фильтрацией и `warning` (cap 200 мог отрезать); human-вывод `kind name (container) [relation:declaration] [origin:module] uri:l:c`, hint при пустом, warning в stderr; JSON/batch поля `origin/module/relation/declaration/hint/warning`; batch whitelist `scope/class/container/module/exact/kind` + валидация. |
| Тесты | Rust: **462 passed, 0 failed, 1 ignored** (+unit на scope-графы, профильные маски/parents, env scope, дубликаты, input/reverse scope навигации, `Class.Method`/`Class`/modded/профили, project-first/cap/фильтры/валидацию/JSON). Python: **59 OK** (`tools/test_lsp_query.py`, +24 теста). |
| E2E / baseline | `dayz-devaliada --profile server`: `references` на `OSD_ObjectiveDispatch.Check` — **5 локаций** (вкл. `tR_Custom/.../OSD_ObjectiveDispatch_BanditCamp.c:10:23` и `:13:17`), `implementation` — **1** (`...:10:18`), `rename` dry-run — 5 edits (вкл. `tR_Custom`, без legacy OneShot); `symbols OSD_ObjectiveDispatch.Check` → origin plain (OneShotDevaliada) + origin modded (tR_Custom), без `JMPermission`/`ExpansionZone`; `PlayerBase.Cast`/`ItemBase.Cast` → `Class.Cast parent:inherit` (`enscript.c:94:15`); `Class.Check` → hint; `ObjIntersect.View` (dotted enum) → fallback global найден; дубли `OneShot`/`OneShotDevaliada`/`tR_Custom` — 0 ERROR; синтетические дубли one-way/project-dep/modded/#ifdef — по политике. Старый/новый diagnostics (4 репо × client/server): dayz-devaliada 0/0, dayz-devaliada-exp 0/0, @AutoCarMod 0/0, botorama +4 warning на `src/loadout/4_World/dmLoadoutApplier.c:84,259` (`Unknown type`/`Undefined identifier` `dmAISurvivorBase`) — **осознанное отличие**: loadout использует класс из core, но `src/loadout/config.cpp` requiredAddons = `dmBotorama_Cons`/`dmBotorama_Reg` без Core (Core зависит от Loadout); LSP больше не маскирует отсутствие зависимости глобальным env. Perf: batch diagnostics dayz-devaliada 3.1 s (old 3.3–3.8), botorama 2.7 s (old 1.8–2.2), devaliada-exp 2.6 s; env.build 38/16/27 (2 base + overlays ~12 мс), `doc.analyze` = числу файлов. |

## Связанные материалы

- План реализации: [`docs/plans/workspace-symbols-scope-and-class-hierarchy.md`](../docs/plans/workspace-symbols-scope-and-class-hierarchy.md) — согласованная модель scope (`module + requiredAddons + dependencyRoots`), ERROR дублей plain-классов, алгоритм `Class.Method`/`--class` (self + предки + `modded`, включая `Class`, без потомков), фильтры/ранжирование `workspace/symbol` и CLI, custom-команда `enforceScriptLsp.workspaceSymbols`, атомы M1–M4 и критерии приёмки.
- Ранее отмеченное ограничение: `feedback/2026-12-19-multimod-nested-config-not-indexed.md`
  («у `symbols` нет фильтра `--scope`»).
- Обновлённый скилл `lsp-investigation` (botorama + dayz-devaliada): `symbols` — глобальный
  поиск, не доказательство принадлежности классу; для member lookup — `document-symbols`/
  `references`/`hover` с `resolved:`.
