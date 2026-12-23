# План: visibility scope (requiredAddons), дубликаты классов, `Class.Method` и `workspace/symbol`/CLI `symbols`

- **Дата**: 2026-12-23
- **Связанный фидбэк**: [`feedback/2026-12-23-workspace-symbols-scope-and-ranking.md`](../../feedback/2026-12-23-workspace-symbols-scope-and-ranking.md)
- **Требования заказчика**: [`workspace-symbols-scope-and-class-hierarchy-requirements.md`](workspace-symbols-scope-and-class-hierarchy-requirements.md) (источник истины при расхождениях)
- **Статус**: согласован с заказчиком, готов к реализации (атомы M1–M4)
- **Контекст**: `enforce-script-lsp` (Enforce Script LSP для DayZ/Enfusion)

## 1. Цели

1. **Видимость модулей (scope)** — при работе с файлом учитывать только его модуль, транзитивный
   `requiredAddons[]` и `dependencyRoots`; при отсутствии файла (workspace/symbol, CLI `symbols`) —
   все проектные модули + `dependencyRoots`.
2. **ERROR дубликатов plain-классов** — сравнение в видимом scope и активном профиле; `modded class`
   не дубликат; диагностика ставится на оба объявления.
3. **`Class.Method` / `--class`** — member lookup с подъёмом по цепочке предков (включая неявный
   `Class`), с классификацией `origin|parent × inherit|modded`; вниз к потомкам не идём.
4. **`workspace/symbol` и CLI `symbols`** — project-first ранжирование, фильтры
   `--scope root|deps|all`, `--class`, `--container`, `--exact`, `--kind`, `--limit` до cap 200,
   origin/модуль, классификация, `Class.Method`, подсказка при пустом результате.
5. **Совместимость с LSP**: стандартный `workspace/symbol` отдаёт `SymbolInformation[]` без
   нестандартных полей; расширенные фильтры/классификация/метаданные — через
   `workspace/executeCommand` (`enforceScriptLsp.workspaceSymbols`).

## 2. Согласованная модель видимости (scope)

**Модуль** файла — ближайший `config.cpp` вверх по директории (`Workspace::module_key_for`).

**Scope для файла** `context_scope(uri)`:

```
visible(uri) = { module(uri) }
             ∪ transitive_closure(requiredAddons(module(uri)))   # config.cpp-модули, разрешённые
                                                                  # через addon_names; проектные и
                                                                  # dependency-конфиги, рекурсивно
             ∪ все файлы под dependencyRoots
```

- Рекурсивно: для каждого найденного `config.cpp`-зависимости берутся и его `requiredAddons`, пока
  множество не стабилизируется.
- `dependencyRoots` всегда видимы (vanilla, Expansion, COT, CF и др.) — для любого модуля.
- **Без файла** (`workspace/symbol`, CLI `symbols` без файлового контекста): все проектные модули под
  `root` + все `dependencyRoots` — как сейчас; при дубликатах класса показывать кандидатов с меткой
  модуля (не угадывать), сужать через `--module`/`--container`.
- **Reverse scope** для `references`, `implementation`, call hierarchy (`incoming-calls`/
  `outgoing-calls`) и `rename`: модуль объявления `M` + все проектные модули `X`, у которых `M`
  входит в транзитивный `requiredAddons`-closure (зависимые от `M`), + `dependencyRoots`. Это
  **не** forward-scope файла запроса: запрос от базового метода `OneShotDevaliada` обязан видеть
  вызовы/override/rename в `tR_Custom`. Для символа из `dependencyRoots` зависимыми считаются все
  проектные модули. Допускается явный широкий режим (`--scope all`/`--all-scopes`) для
  references/rename (soft deps).
- **Input scope** (диагностика, резолв типов/членов, hover/goto/type-definition/completion внутри
  файла) — модуль файла + его транзитивные `requiredAddons` + `dependencyRoots`. Файлы вне
  `config.cpp` — fallback на полный scope.
- **Профильная видимость** (активный `client`/`server`) учитывается не только для дубликатов, но и
  для `class_parents`/членов/резолва: `Class.Method`/hover не должны брать декларацию из
  неактивной ветки (`Man`, `Transport`, `ExpansionAirdropContainerBase`). Hot reload `config.cpp`
  должен инвалидировать closure, `env_cache` и профильные маски (тест/проверка).
- Файл вне какого-либо `config.cpp` (нескомпилированный/неизвестный) — fallback: полный scope
  (все проектные модули + `dependencyRoots`), чтобы не ломать существующее поведение.
- Файлы внутри `dependencyRoots`: их собственные diagnostics подавляются (как сейчас,
  `diagnoseDependencyRoots=false`); они видны всем scope.

### Пример (`root = /home/devalio/dayz/Work/dayz-devaliada`)

| Файл/модуль | Видит | Не видит |
|---|---|---|
| `OneShotDevaliada/4_World/OSD_QuestInstance.c` | `OneShotDevaliada`, `OneShotDevaliada_LanguageCore`, `dependencyRoots` | `OneShot` (legacy), `tR_Custom` |
| `tR_Custom/.../fingerlessgloves.c` | `tR_Custom` (+ его подмодули по `requiredAddons`), `OneShotDevaliada` и её closure, `dependencyRoots` | legacy `OneShot` |
| `OneShot/scripts/Core/3_Game/Time.c` | модули `OneShot` (Core/Craft/Mission/... по `OneShotDevaliadaCore`-зависимостям), `dependencyRoots` | `OneShotDevaliada`, `tR_Custom` |

### Дубликаты plain-классов

Фактические находки (скан 2026-12-23):
- `dayz-devaliada` (4 пары, все вне scope друг друга): `OSD_QuestInstance`
  (`OneShot/scripts/Mission/.../QuestInstance.c` vs `OneShotDevaliada/4_World/OSD_QuestInstance.c`),
  `OSD_Time` (`OneShot/scripts/Core/3_Game/Time.c` vs `OneShotDevaliada/3_Game/OSD_Time.c`),
  `OSD_WriteLog` (`OneShot/scripts/Core/3_Game/WriteLog.c` vs `OneShotDevaliada/4_World/OSD_Log.c`),
  `CraftFingerlessGloves` (`OneShot/scripts/Craft/.../fingerlessgloves.c` vs
  `tR_Custom/tR_Devaliada/.../fingerlessgloves.c`); также дублируется top-level функция `OSD_Print`.
- `dayz-devaliada-exp`: `CraftFingerlessGloves` (`OneShot` vs `tR_Custom`).
- `botorama`, `@AutoCarMod`: 0.
- В `dependencyRoots` сырой скан даёт 20 имён, но это взаимоисключающие `#ifdef`-ветки (`Man`,
  `CargoList`, `Transport`, `ExpansionAirdropContainerBase` и др.) или отключённые preload-define
  файлы (`ExpansionUniversalWheel.c` под `#ifndef EXPANSION_UNIVERSAL_WHEEL_DISABLE`).

Правило диагностики:
- project+project (видят друг друга) → ERROR на **обоих** объявлениях, сообщение вида
  `Duplicate plain class 'X': also declared at <path>:<line> (<module>)`;
- project+dependency → ERROR только на проектном объявлении (dependency-локация в сообщении;
  dependency-диагностики подавлены); dependency+dependency → диагностик нет;
- нескомпилированный файл вне `config.cpp` — без нового шума (old-vs-new не даёт новых ошибок);
- сравниваются только plain-объявления (`modded class` исключён и легален в любом количестве);
- только активный профиль (`client`/`server`): объявления из неактивной `#ifdef`-ветки не считаются
  (нужна профильная видимость объявлений в индексе);
- только видимые модули/files в scope документа; dependency-файлы не публикуют диагностику
  (существующая политика `diagnoseDependencyRoots`).

## 3. `Class.Method` / `--class` (member lookup)

- **`A.Method` ≡ `--class A` + имя `Method`**:
  1. Объявления `Method` в `A`: plain → `origin:inherit`, modded-декларации → `origin:modded`
     (plain раньше modded).
  2. Подъём по effective-цепочке `extends` до неявного корня `Class` (через
     `class_parents`/`ancestry_chain` в scope): в каждом предке все найденные объявления
     plain/modded → `parent:inherit` / `parent:modded`, порядок от ближайшего предка к дальнему.
  3. **Вниз к наследникам не идём** (ни для обычных классов, ни для `Class`). Для override-семейства —
     `implementation`, для широкого поиска — глобальный `symbols Method`.
  4. `Class`: корень без предков; запрос `Class.Member` ищет только `Class` + `modded class Class`.
     Если члена нет — пусто + подсказка:
     `Check не объявлен в Class (включая modded Class). Для глобального поиска: symbols Check --exact [--scope root|deps]; для точного класса: symbols Check --container <ClassName>; для override-семейства: implementation.`
- **Класс в `A.Method`** ищется точно (case-insensitive); имя члена — обычный матчинг
  `exact/prefix/substring` с ранжированием; `--exact` — только точное имя.
- **Классификация находки**: `relation: origin | parent`, `declaration: inherit | modded`
  (`child` не генерируется). Отдельный `implicit`-флаг для `Class` не нужен: `parent:inherit` +
  `containerName = Class` достаточны.
- **Без файла** (CLI `symbols A.Method`, `--class A`): если имя класса `A` объявлено в нескольких
  модулях (например, независимые `OSD_QuestInstance`), цепочка предков считается в scope каждого
  модуля-кандидата, результаты объединяются и помечаются модулем; `--module` сужает.
- **`--container NAME`** — строгий точный фильтр по `containerName == NAME` без раскрытия иерархии
  (для «все объявления ровно в этом классе»); `--class` — иерархический (self + предки).

## 4. `workspace/symbol` и CLI `symbols`

### Сервер
- `WorkspaceSymbolQuery { query, scope: root|deps|all, class, container, module, exact, kind, limit }`.
  `--module NAME` — обязательный фильтр по короткому имени `config.cpp` (case-insensitive), в т.ч.
  для разрешения дубликатов без файла.
- Ранжирование: `(match_quality, origin_rank, lower_name, name, uri, line, col)`:
  - `match_quality`: exact 0 / prefix 1 / substring 2 (как сейчас);
  - `origin_rank`: project 0 / dependency 1 (project-first при равном качестве совпадения);
  - cap `WORKSPACE_SYMBOL_LIMIT = 200` применяется **после** фильтров и ранжирования.
- `Class.Method` в query: класс — точно (case-insensitive), имя — обычный матчинг; результаты
  ограничены цепочкой предков (см. §3).
- `origin`/`module`: `project`/`dep` + модуль (короткое имя/путь `config.cpp`, см. ниже);
  для dependency-файлов модуль — ближайший dependency `config.cpp` или корень зависимости.
- **Стандартный `workspace/symbol`**: параметры/ответ без изменений (`SymbolInformation[]`,
  cap 200); project-first ранжирование, `Class.Method` и hierarchy-aware `--class`-семантика
  применяются сервером, но нестандартных полей в ответе нет.
- **Custom-команда** `workspace/executeCommand`:
  `enforceScriptLsp.workspaceSymbols` с аргументом-объектом
  `{query, scope, class, container, module, exact, kind, limit}`; возвращает расширенные записи
  (стандартные поля + `origin`, `module`, `relation`, `declaration`) и `hint` (если пусто).
  Команда регистрируется в `executeCommandProvider.commands`.
- Валидация аргументов: `--class` + `--container` одновременно — ошибка; `--class` +
  `Class.Method` с конфликтующими классами — ошибка; `--limit` только положительный (0 = default
  200, max 1000); неизвестные `kind`/`scope` — ошибка; `scope` default `all`.

### CLI `tools/lsp_query.py`
- Флаги `symbols`: `--scope {root,deps,all}`, `--class NAME`, `--container NAME`, `--module NAME`,
  `--exact`, `--kind {class,enum,function,method,field,variable,enumvariant}`, `--limit N`.
- Голый `symbols <query>` — стандартный `workspace/symbol`; **любой** расширенный флаг (включая
  `--limit`) → custom-команда (иначе `--limit` не применить до cap 200). Fallback на стандартный
  запрос/клиентскую фильтрацию только если сервер не поддерживает команду — с явным
  предупреждением, что cap 200 мог отрезать результаты.
- `Class.Method` работает без `--class`.
- Человекочитаемый вывод:
  `method Check (OSD_ObjectiveDispatch) [origin:inherit] [project:OneShotDevaliada] path:line:col`
  (`parent:inherit` и т.п.; для dependency — `[dep:<module>]`); пустой результат `Class.X` печатает
  подсказку.
- `--json`/`--batch-jsonl`: добавить `origin`, `module`, `relation`, `declaration`, `hint`;
  в batch whitelist — поля `scope`, `class`, `container`, `module`, `exact`, `kind`, `limit`
  и их валидация (ошибка → `ok:false`, серия не рвётся).
- `--limit`: передаётся на сервер, чтобы фильтрация/обрезка шла до cap 200.
- `--help`/docstring обновить.

## 5. Атомы реализации (M1–M4)

### M1. Visibility scope + scope-aware среда/навигация + ERROR дублей
1. `src/workspace.rs`:
   - `requiredAddons`-closure по config-модулям (переиспользовать `module_dependencies`,
     `addon_names`, включая configs внутри `dependencyRoots`; мемоизировать);
   - `visible_modules_for_path` / `visibility_scope_for_path(path)`;
   - `is_dependency_path(path)`/классификация URI (модуль/зависимость);
   - unit-тесты графа (`OneShot`/`OneShotDevaliada`/`tR_Custom`, транзитивность, nested
     config.cpp, dependencyRoots, fallback вне config).
2. `src/index.rs`:
   - профильная видимость объявлений/членов/родителей (client/server mask или defines-hash) —
     для дублей, `class_parents`/членов/резолва; при необходимости bump кэша v5→v6;
   - `input_scope(uri)` и `reverse_scope(module)`: фильтрация видимых объявлений/родителей/
     occurrences; API для фильтрации occurrences/identities по scope; профильно-корректный выбор
     `class_parents`; hot reload-инвалидация.
3. `src/semantic.rs` / `src/lsp.rs`:
   - `GlobalEnvironment` и env_cache по `(scope, profile)`; LRU/память проверить;
   - input scope: lookup/member resolution/derived classes/ancestry/hover/goto/type-definition/
     completion; reverse scope: references/implementation/call hierarchy/rename (модуль объявления +
     зависимые модули + dependencyRoots);
   - ERROR дубликата plain-класса (политика project/project, project/dependency, dependency/dependency,
     вне config) в `analyze_document_impl`;
   - тесты: scope-видимость (`OneShotDevaliada` не видит `OneShot`/`tR_Custom`; `tR_Custom` видит
     `OneShotDevaliada`), reverse scope (`references`/`implementation`/`rename`/call hierarchy видят
     `tR_Custom`), дубли (plain vs modded vs `#ifdef`-ветки), profile-aware parent/member,
     env_cache per scope, hot reload config.cpp.
4. Проверка: `cargo test`; old-vs-new diagnostics по 4 репо × client/server (ожидание added 0,
   removed 0; новые ошибки от скрытых sibling-ссылок — разобрать отдельно).

### M2. Резолвер иерархии `A.Method`
- `src/index.rs`: сбор кандидатов `A` + предков (plain/modded, `origin/parent × inherit/modded`),
  порядок origin → ближайший родитель → дальше; `Class` — только сам + modded; `--container` —
  точный container без иерархии; без файла — per-module scope кандидатов.
- Тесты: `ItemBase.Cast` → `origin` (если есть) + `Class.Cast parent:inherit`;
  `Class.Check` → пусто (потомки не ищутся), `modded class Class`; override-цепочка
  (origin + parent:inherit), modded-объявления предков, `--exact`/матчинг имени.

### M3. `workspace/symbol` + CLI
- `src/lsp.rs`: `WorkspaceSymbolQuery` (включая `module`), фильтры, ранжирование,
  `origin/module`, hierarchy-aware `Class.Method`, custom-команда + capabilities, валидация,
  подсказка; стандартный ответ не меняется; profile-aware/scope-aware резолвер `Class.Method`.
- `tools/lsp_query.py`: флаги (включая `--module`), custom-команда при любом расширенном флаге,
  fallback с предупреждением, вывод, JSON/batch, help; Python-тесты (`tools/test_lsp_query.py`).
- Тесты Rust: project-first (project URI лексикографически позже dep — всё равно выше), cap после
  фильтра/ранжирования (project-символ не теряется за 200 dep), `Class.Method`, `--exact`
  (`CHECK_*` отсекаются), scope/kind/container/limit, modded-цепочка, пустой `Class.X` hint.

### M4. Документация, фидбэк, E2E, ревью, деплой
- `README.md` (workspace symbols, CLI, ограничения), `TUTORIAL.md` (CLI-таблица/примеры),
  `AGENTS.md` (index/visibility/LSP/CLI), `IMPLEMENTATION.md`, `tools/lsp_query.py --help`.
- `feedback/2026-12-23-workspace-symbols-scope-and-ranking.md`: «Что сделано» (таблица),
  ссылка на этот план сохранена; `feedback/index.md`: строка статуса → ✅ + ссылка на план.
- E2E: `dayz-devaliada`:
  - `symbols Check` — project exact выше dep exact; `--exact` без `CHECK_*`; `--scope root|deps`;
  - `symbols OSD_ObjectiveDispatch.Check` — только этот класс (и предки/modded), без
    `JMPermission`/`ExpansionZone`; `PlayerBase.Cast` → `Class.Cast [parent:inherit]`;
  - `symbols Check --container OSD_ObjectiveDispatch` — ровно класс; `--kind method`;
  - подсказка для `Class.Check`; `--json`/batch;
  - scope: файл `OneShotDevaliada` не находит символы `OneShot`/`tR_Custom`, `tR_Custom` находит
    `OneShotDevaliada`; дубли в видимом scope — 0 ERROR (проверить `diagnostics` на дублях);
  - `references` на `OSD_ObjectiveDispatch.Check` остаётся identity-scoped;
  - old-vs-new diagnostics (4 репо × client/server): added 0 / removed 0 (или разбор
    ожидаемых изменений), startup-репро без регрессий.
- `dayz-reviewer` (триггер: нетривиальные изменения, новые методы/поля) → rework при
  критично/важно; косметика — в techdebt/комментарии.
- Коммиты по атомам (M1–M4), после PASS — сборка release, атомарный деплой
  `/opt/enf-lsp/enforce-script-lsp` + синхронизация `/opt/enf-lsp/lsp_query.py` с
  `tools/lsp_query.py` (сейчас там старая копия), перезапуск `--stdio`, фиксация sha256; push не
  делать.
- Обновить `lsp-investigation` в `botorama/.opencode/skills/` и `dayz-devaliada/.opencode/skills/`.

## 6. Риски и меры

| Риск | Мера |
|---|---|
| Reverse scope vs forward scope: фильтрация references forward-scope'ом потеряет `tR_Custom` | Derive query scope from declaration module; проверить baseline: 5 ссылок (2 в `tR_Custom`), 1 implementation, rename dry-run правит `tR_Custom`; unit-тест reverse scope. |
| Profile-aware parent/member (`Man`/`Transport`/`ExpansionAirdropContainerBase`) | Хранить профильную видимость объявлений/родителей; тесты на `#ifdef/#else` фикстурах и реальных dependency. |
| Scope-aware env/index — глубокий рефакторинг; можно сломать резолв/навигацию | Сначала чистые функции visibility в `Workspace` + тесты; фильтрация централизованно; `cargo test` 405+ после каждого шага; old-vs-new diagnostics на 4 репо. |
| `requiredAddons`-резолв неполный (nested config, addon_names) → ложные `Undefined type` | Тесты графа на реальных именах (`OneShotDevaliadaCore`, `OneShotDevaliada_LanguageCore`, `OneShotDevaliada`, nested `tR_Custom/dz/...`); fallback только для файлов вне config; E2E проверяет новые ошибки. |
| Profile-aware дубли: `#ifdef`-ветки дают ложные ERROR (`Man`, `ExpansionAirdropContainerBase`) | Хранить профильную видимость объявлений (mask/defines hash) в индексе; `modded` исключён; unit-тесты на `#ifdef/#else` и `modded`; dependency diagnostics подавлены. |
| Duplicate-классы без файла в `workspace/symbol`/hierarchy | Без файла scope = все проектные + dependencyRoots; для `Class.Method`/`--class` — цепочка в scope каждого модуля-кандидата + метка `module`; `--container`/`--module` для сужения. |
| Производительность (фильтрация, env cache, closure) | Мемоизация closure по модулю; env_cache с ключом scope; фильтрация по `HashSet` URI/модулей; логировать init/reanalyze; проверить тайминги E2E. |
| LSP-совместимость | Стандартный `workspace/symbol` — только `SymbolInformation[]`; фильтры/классификация — через `workspace/executeCommand`; `references`/`hover`/`goto` семантика не меняется. |
| `Class.Method` шум/неоднозначность | Вниз не идём; `Class` — только сам + `modded`; `--exact`; cap после фильтров; подсказка при пустом `Class.X`. |
| Текущие дубли/legacy `OneShot` | ERROR-проверка по видимому scope → 0 ошибок на текущих проектах; legacy `OneShot` остаётся в репо, но вне scope `OneShotDevaliada`/`tR_Custom`; при появлении ERROR — разбирать как реальный конфликт. |

## 7. Принятые решения (журнал)

- Scope с файлом (input) = ближайший `config.cpp` + транзитивные `requiredAddons` + `dependencyRoots`;
  без файла — все проектные модули + `dependencyRoots`; reverse scope для
  references/implementation/call hierarchy/rename = модуль объявления + зависимые модули +
  `dependencyRoots`.
- `--module` — обязательный фильтр по модулю; custom-команда при любом расширенном флаге, включая
  `--limit`; `--class`+`--container` одновременно → ошибка.
- Модуль = ближайший `config.cpp` вверх по директории.
- ERROR дубликата plain-класса — на обоих объявлениях; `modded` и неактивные `#ifdef`-ветки не
  дубликаты.
- `Class.Method`/`--class` — `origin` (A) + все предки (`parent`) до неявного `Class`, plain/modded;
  вниз не идём; `Class` — standalone + modded; `--container` — точный `containerName` без иерархии.
- Классификация: `origin|parent` × `inherit|modded`; `implicit`-флаг не нужен.
- `workspace/symbol` — без нестандартных полей; расширенный ответ/фильтры — custom-команда
  `enforceScriptLsp.workspaceSymbols`; project-first ранжирование и cap после фильтров.
- Подсказка при пустом `Class.X`: `symbols X --exact [--scope root|deps]` / `--container <ClassName>` /
  `implementation`.

## 8. Критерии приёмки

- [ ] `symbols Check` в `dayz-devaliada`: exact project `OSD_ObjectiveDispatch.Check` (base +
      modded `tR_Custom`) выше exact dependency-совпадений; `--scope root`/`--scope deps`
      работают; `--exact` не возвращает `CHECK_*`; `--module OneShotDevaliada` отсекает legacy;
      baseline 200/8/192 и 5 references (2 в `tR_Custom`), 1 implementation сохранены.
- [ ] `symbols OSD_ObjectiveDispatch.Check` возвращает `OSD_ObjectiveDispatch.Check` (и предков/
      modded-цепочку), не возвращает `JMPermission.Check`/`ExpansionZone.Check`; подсказка для
      `Class.Check` корректна.
- [ ] `symbols PlayerBase.Cast` показывает `Class.Cast` с `parent:inherit`; `Class.Method` вниз
      не разворачивается; `--container` — только точный класс.
- [ ] Файл `OneShotDevaliada` не видит символы/классы `OneShot`/`tR_Custom`; `tR_Custom` видит
      `OneShotDevaliada`; дубли plain-классов в видимом scope — 0; искусственный дубль в scope даёт
      ERROR на обоих объявлениях; `modded`/`#ifdef`-ветки не флагуются.
- [ ] `references` по `OSD_ObjectiveDispatch.Check` остаётся identity-scoped; old-vs-new diagnostics
      (4 репо × client/server) — added 0/removed 0 (или согласованный разбор); Rust/Python-тесты
      зелёные; ревью пройдено (критично/важно — rework); деплой выполнен, sha256 зафиксирован.
