# Требования заказчика к плану: visibility scope, дубликаты классов, `Class.Method` и `workspace/symbol`/CLI

- **Дата**: 2026-12-23
- **Связанный план**: [`docs/plans/workspace-symbols-scope-and-class-hierarchy.md`](workspace-symbols-scope-and-class-hierarchy.md)
- **Связанный фидбэк**: [`feedback/2026-12-23-workspace-symbols-scope-and-ranking.md`](../../feedback/2026-12-23-workspace-symbols-scope-and-ranking.md)
- **Назначение**: зафиксировать бизнес-требования, обязательные решения и проверяемые ожидания, чтобы исполнитель мог самостоятельно разрешать возникающие вопросы, не ломая реальные сценарии использования LSP в `dayz-devaliada`/`botorama`.

---

## 1. Зачем это нужно (бизнес-контекст)

LSP `enforce-script-lsp` используется **не как игрушка для Ctrl+T**, а как основной инструмент исследования кода для разработки модов DayZ (`OneShotDevaliada`, `tR_Custom`, legacy `OneShot`, `botorama` и др.):

- оркестратор и субагенты (`dayz-research`, `dayz-dev`, `dayz-reviewer`) работают **через CLI** `lsp_query.py` в batch/JSON-режиме;
- человек работает через VS Code (hover/goto/references/Ctrl+T);
- агент отвечает на вопросы: «как работает условие/гейт», «где используется/кто вызывает метод», «что сломается при изменении», «есть ли `modded`-override в зависимом моде», «какой метод у класса `A` и от какого родителя он унаследован».

Проблемы, которые реально мешают работе и ради которых затевается задача:

1. **`symbols Check` в монорепо `dayz-devaliada`** возвращает 200 результатов (cap), из них только 8 точных имён `Check`, а проектный `OSD_ObjectiveDispatch.Check` находится на позиции 5 — после exact-совпадений из `dependencyRoots` (`JMPermission.Check`, `ExpansionZone.Check` и т.д.). Шум от зависимостей и substring-совпадений (`CHECK_*`) мешает найти нужный символ.
2. **`symbols OSD_ObjectiveDispatch.Check` пуст** — нельзя спросить «дай метод `Check` у класса `OSD_ObjectiveDispatch`» и получить именно его (с учётом `modded` и предков).
3. **Дубликаты legacy-модов**: в `dayz-devaliada` есть старые модули `src/mods/OneShot/**`, которые дублируют имена классов (`OSD_QuestInstance`, `OSD_Time`, `OSD_WriteLog`, `CraftFingerlessGloves`) с активными `OneShotDevaliada`/`tR_Custom`. Без scope-модели они создают шум/ложные конфликты и мешают понимать, чей символ используется.
4. **Потеря зависимых модов недопустима**: базовые классы `OneShotDevaliada` модифицируются/переопределяются в `tR_Custom` (который зависит от `OneShotDevaliada` по `requiredAddons`). При запросе `references`/`implementation`/`rename`/call hierarchy от базового метода в `OneShotDevaliada` **обязаны** находиться вызовы и override в `tR_Custom`, иначе агент/ревьюер пропустит хуки и сломает анализ радиуса изменений.
5. **`Class` — неявный корень Enforce**: вызов `ItemBase.Cast`/`PlayerBase.Cast` реально резолвится в `Class.Cast`. Пользователь должен видеть это как наследование от родителя с пометкой `parent:inherit`, а не как «символа нет». При этом `Class.Check` — это member lookup **только для `Class`** (+ `modded class Class`), а не глобальный поиск по всем классам, неявно наследующим `Class`.

### Ожидаемый результат для пользователя

- `symbols Check` (глобальный поиск) остаётся глобальным по имени, но проектные точные совпадения идут выше dependency-совпадений; есть фильтры, чтобы убрать шум.
- `symbols OSD_ObjectiveDispatch.Check` / `--class OSD_ObjectiveDispatch` находят `Check` в `OSD_ObjectiveDispatch` и его `modded`-декларациях, поднимаются к предкам (включая `Class`), но **не ищут по потомкам/неродственным классам**.
- `references`/`implementation`/`call hierarchy`/`rename` от объявления в базовом модуле видят зависимые модули (в частности, `tR_Custom` для `OneShotDevaliada`).
- Диагностика файла видит только его модуль + транзитивные `requiredAddons` + `dependencyRoots`, поэтому legacy `OneShot` не конфликтует с `OneShotDevaliada`; при этом `tR_Custom` видит `OneShotDevaliada`.
- Дубликаты plain-классов в видимом активном профиле — ERROR на обоих объявлениях (кроме dependency-файлов), `modded` и неактивные `#ifdef`-ветки не считаются дубликатами.

---

## 2. Главные правила разрешения неоднозначностей (для исполнителя)

Если в процессе реализации возникнет вопрос — сначала применяй эти правила в указанном приоритете:

1. **Навигация к зависимым важнее «чистоты» scope.** Если символ объявлен в базовом модуле, `references`/`implementation`/call hierarchy/`rename` **обязаны** включать зависимые модули (те, чей `requiredAddons`-closure содержит базовый модуль) и `dependencyRoots` (usages в dependency roots — по-прежнему только с `--index-dependency-usages`). Нельзя направлять query-scope только вниз по зависимостям от файла запроса.
2. **Scope для входа (input scope) — только то, что реально доступно файлу.** Диагностика, резолв типов/членов, hover/goto/type-definition внутри файла используют модуль файла + транзитивные `requiredAddons` + `dependencyRoots`. Файлы вне `config.cpp` — fallback на полный scope (не ломать старое поведение).
3. **Неоднозначность без файла не «угадывать».** Если в запросе без файлового контекста (`workspace/symbol`/CLI `symbols`) имя класса/модуля встречается в нескольких модулях (как `OSD_QuestInstance` в legacy `OneShot` и `OneShotDevaliada`), показывать кандидатов с меткой модуля и дать сузить через `--module`/`--container`; не выбирать молча один вариант.
4. **Стандартный LSP не ломаем.** Стандартный `workspace/symbol` отдаёт только `SymbolInformation[]` (без нестандартных полей), глобальный поиск остаётся глобальным (unrelated-классы в `symbols Check` допустимы), а расширенные фильтры/классификация/подсказки идут через custom-команду/CLI.
5. **Не искать вниз без явной команды.** `Class.Method` и `--class` ищут только self + предков; для override-семейства есть `implementation`, для широкого поиска — глобальный `symbols Method`.
6. **Детерминизм и совместимость.** Порядок выдачи/тесты детерминированы; регистр и матчинг — как у существующего `workspace/symbol` (case-insensitive); существующие команды CLI/LSP не ломать.

---

## 3. Обязательные функциональные требования

### 3.1. Scope видимости

- **Модуль файла** — ближайший `config.cpp` вверх по директории (как `Workspace::module_key_for`).
- **Input scope файла**: `{module(uri)} ∪ transitive_closure(requiredAddons(module(uri))) ∪ все dependencyRoots`.
  - `requiredAddons` разрешать через существующие `module_dependencies`/`addon_names`, включая конфиги внутри `dependencyRoots`, рекурсивно до стабилизации; мемоизировать.
  - Для `OneShotDevaliada` недоступны `OneShot` (legacy) и `tR_Custom`; для `tR_Custom` доступна `OneShotDevaliada`; `OneShot` legacy не видит `OneShotDevaliada`/`tR_Custom`. `dependencyRoots` видны всем.
- **Query/reverse scope**:
  - `references`, `implementation`, call hierarchy (`incoming-calls`/`outgoing-calls`), `rename` от объявления в модуле `M`: модуль `M` + все проектные модули `X`, у которых `M` в транзитивном `requiredAddons`-closure (то есть зависимые от `M`), + `dependencyRoots`.
  - Для символа из `dependencyRoots` все проектные модули являются зависимыми (dependencyRoots видны всем) — текущее поведение сохраняется.
  - Дополнительно допускается явный широкий режим (например `--scope all`/`--all-scopes`) для references/rename, если нужен поиск usages в модулях, не объявивших зависимость (soft deps); по умолчанию — reverse scope, чтобы не терять зависимости.
- **Диагностика**: только видимые объявления input scope, только активный профиль (`client`/`server`); dependency-файлы диагностику не публикуют (как при `diagnoseDependencyRoots=false`).
- **`#ifdef`/профили**: профильная видимость объявлений должна учитываться **не только для диагностики дублей**, но и для выбора `class_parents`/членов/резолва по активному профилю. Нельзя, чтобы `Class.Method`/hover брали декларацию из неактивной ветки dependency-модуля (`Man`, `Transport`, `ExpansionAirdropContainerBase` и т.п.).
- **Hot reload `config.cpp`**: изменение `requiredAddons`/модулей должно инвалидировать closure/env_cache/профильные маски (добавить тест/проверку).

### 3.2. Дубликаты plain-классов

- Сравнение только plain-объявлений классов; `modded class` не дубликат; только активный профиль; только видимый scope.
- Политика диагностики:
  - проект + проект (видят друг друга) → ERROR на **обоих** объявлениях: `Duplicate plain class 'X': also declared at <path>:<line> (<module>)`;
  - проект + dependency → ERROR только на проектном объявлении (dependency-диагностика подавлена); сообщение указывает dependency-локацию;
  - dependency + dependency → диагностик нет (их файлы не публикуют);
  - дубликат в нескомпилированном файле вне config — не должен добавлять шум (поведение согласовать, но old-vs-new не должен дать новых ошибок).
- На текущих 4 репозиториях (`dayz-devaliada`, `dayz-devaliada-exp`, `botorama`, `AutoCarMod`) `old-vs-new diagnostics` (client/server) должен дать **added 0 / removed 0** (или явно разобранное отличие с доказательством, что это не ложный конфликт).

### 3.3. `Class.Method` / `--class` / `--container`

- `A.Method` ≡ `--class A` + имя `Method`. Алгоритм:
  1. объявления `Method` в `A` (plain → `origin:inherit`, `modded`-декларации → `origin:modded`, plain раньше modded);
  2. подъём по effective-цепочке `extends` до неявного `Class`; в каждом предке — все найденные plain/modded объявления с `parent:inherit`/`parent:modded`, от ближайшего предка к дальнему;
  3. **вниз к наследникам не идти** (ни для обычных классов, ни для `Class`);
  4. `Class.Member` ищет только `Class` (+ `modded class Class`); если члена нет — пустой результат + подсказка:
     `Member не объявлен в Class (включая modded Class). Для глобального поиска: symbols Member --exact [--scope root|deps]; для точного класса: symbols Member --container <ClassName>; для override-семейства: implementation.`
- `--container NAME` — строгий фильтр по `containerName` без иерархии (для «все объявления ровно в этом классе»); `--class NAME` — иерархический. Оба флага одновременно → ошибка валидации (или явно определённый приоритет; лучше ошибка).
- Класс в `A.Method` и `--class`/`--container`/`--module` — case-insensitive (согласованно с `workspace/symbol`).
- Классификация результата: `relation: origin|parent`, `declaration: inherit|modded`; отдельный `implicit`-флаг не нужен.
- Без файлового контекста при дубликатах класса (`OSD_QuestInstance` в legacy `OneShot` vs `OneShotDevaliada`): считать цепочку предков в scope каждого модуля-кандидата, помечать модулем; `--module` сужает.
- Если в `A.Method` класс `A` не найден: для CLI — пустой результат + понятная подсказка (не выдавать unrelated-классы); стандартный `workspace/symbol` просто пустой результат.

### 3.4. `workspace/symbol` и CLI `symbols`

- `WorkspaceSymbolQuery { query, scope: root|deps|all, class, container, exact, kind, limit, module }` (добавить `module`, см. ниже).
- Ранжирование: `(match_quality: exact 0/prefix 1/substring 2; origin_rank: project 0/dep 1; lower_name; name; uri; line; col)`. Project-first только при равном качестве совпадения. Cap 200 применяется **после** фильтров и ранжирования.
- `origin`/`module` в расширенном результате: `origin = project|dep`, `module` — короткое имя/путь `config.cpp` (для dependency — конфиг или корень зависимости).
- **Стандартный `workspace/symbol`**:
  - ответ строго `SymbolInformation[]` без нестандартных полей, cap 200;
  - project-first ранжирование и `Class.Method`-семантика работают, но никаких дополнительных полей/подсказок в стандартном ответе нет;
  - глобальный поиск без фильтров остаётся глобальным (unrelated-классы допустимы).
- **Custom-команда** `workspace/executeCommand`:
  - `enforceScriptLsp.workspaceSymbols` с объектом `{query, scope, class, container, exact, kind, limit, module}`;
  - возвращает расширенные записи (стандартные поля + `origin`, `module`, `relation`, `declaration`) и `hint` при пустом результате;
  - валидировать типы/enum/лимиты; default `limit = 200`, max `1000`, `scope` default `all`;
  - зарегистрировать команду в `executeCommandProvider.commands`.
- **CLI `tools/lsp_query.py`**:
  - флаги: `--scope {root,deps,all}`, `--class NAME`, `--container NAME`, `--module NAME`, `--exact`, `--kind {class,enum,function,method,field,variable,enumvariant}`, `--limit N`;
  - **важно:** custom-команда используется при наличии **любого** расширенного флага, включая `--limit` (иначе `--limit` невозможно применить до cap 200); стандартный `workspace/symbol` — только для голого `symbols <query>` или как fallback, когда сервер не поддерживает custom-команду;
  - при fallback на клиентскую фильтрацию — явно предупреждать/документировать, что cap 200 уже мог отрезать результаты; не подавать усечённую выдачу как полную;
  - `Class.Method` работает без `--class`; `--class`/`--container` модифицируют query-семантику;
  - человекочитаемый вывод: `method Check (OSD_ObjectiveDispatch) [origin:inherit] [project:OneShotDevaliada] path:line:col`; dependency — `[dep:<module>]`; пустой `Class.X` печатает подсказку;
  - `--json`/`--batch-jsonl`: поля `origin`, `module`, `relation`, `declaration`, `hint`; batch whitelist: `scope`, `class`, `container`, `exact`, `kind`, `module`, `limit` + валидация;
  - `--help`/docstring документация обновить.
- **`--module NAME`**: фильтр по модулю (короткое имя config: `OneShotDevaliada`, `tR_Custom`, `OneShot`, ...; при необходимости также путь/имя addon; case-insensitive). Нужен для разрешения дубликатов классов без файла (`OSD_QuestInstance`).
- **Валидация**: `--class` + `--container` одновременно — ошибка; `--class` + `Class.Method` с конфликтующими классами — ошибка; `--limit` только положительный/0=default; неизвестные значения kind/scope — ошибка CLI/batch (`ok:false`, серия не рвётся).

### 3.5. Документация, скиллы, деплой

- Обновить `README.md`, `TUTORIAL.md`, `AGENTS.md`, `IMPLEMENTATION.md`, `tools/lsp_query.py --help`.
- Обновить `feedback/2026-12-23-workspace-symbols-scope-and-ranking.md` («Что сделано» таблица) и `feedback/index.md` (статус → ✅ + ссылка на план).
- После деплоя синхронизировать CLI: `/opt/enf-lsp/lsp_query.py` (сейчас там копия от 20 декабря без новых флагов) с `tools/lsp_query.py`; иначе новые флаги недоступны агентам через рабочий путь.
- Обновить скилл `lsp-investigation` в `botorama/.opencode/skills/lsp-investigation/SKILL.md` и `dayz-devaliada/.opencode/skills/lsp-investigation/SKILL.md` (и/или документацию botorama): описать `Class.Method`/`--class`/`--container`/`--module`/`--scope`/`--exact`/`--kind`, project-first, `Class.Cast` как `parent:inherit`, что `Class.Member` не раскрывает потомков, и что reverse-scope сохраняет `tR_Custom` usages.
- Любые изменения исходников модов (`dayz-devaliada`) в рамках проверки не вносить; для проверок использовать временные фикстуры/юнит-тесты.

---

## 4. Проверка на текущем проекте (`dayz-devaliada`)

### 4.1. Базовая точка (до реализации)

Фиксированные факты на текущем коде (профиль `server`, root `/home/devalio/dayz/Work/dayz-devaliada`):

- `symbols Check --json`: 200 результатов (cap), exact `Check` — 8, substring `CHECK_*` — 192; exact dependency-символы (`JMPermission.Check`, `ExpansionZone.Check`, `ExpansionZoneCircle.Check`, `ExpansionZoneCylinder.Check`, `ExpansionZonePolygon.Check`) стоят раньше проектного `OSD_ObjectiveDispatch.Check`.
- `symbols OSD_ObjectiveDispatch.Check`: пусто `[]`.
- `references` на `src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:35:14` (`OSD_ObjectiveDispatch.Check`), `--enclosing --profile server` — 5 ссылок:
  1. `OSD_ObjectiveDispatch.c:35:14 [OSD_ObjectiveDispatch.Check]`
  2. `OSD_ObjectiveDispatch.c:324:15 [OSD_ObjectiveDispatch.EvaluateObjectiveState]`
  3. `OSD_QuestModule.c:4723:52 [OSD_QuestModule.ProcessSpawnObjectivesForInstance]`
  4. `tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c:10:23 [OSD_ObjectiveDispatch.Check]`
  5. `tR_Custom/tR_Devaliada/4_World/BanditCamp/OSD_ObjectiveDispatch_BanditCamp.c:13:17 [OSD_ObjectiveDispatch.Check]`
- `implementation` на тот же метод — 1 локация: `tR_Custom/.../OSD_ObjectiveDispatch_BanditCamp.c:10:18`.
- Дубликаты plain-классов в репо: `OSD_QuestInstance` (`OneShot` legacy vs `OneShotDevaliada`), `OSD_Time`, `OSD_WriteLog`, `CraftFingerlessGloves` (`OneShot` vs `tR_Custom`), top-level `OSD_Print`; все пары — вне scope друг друга.

### 4.2. Команды проверки (после реализации; `$LSP` — обновлённый `tools/lsp_query.py`, `$ROOT=/home/devalio/dayz/Work/dayz-devaliada`)

```bash
# 1. Глобальный поиск: project-first и exact-фильтр
$LSP --root $ROOT --json symbols Check | ...
$LSP --root $ROOT --json symbols Check --exact
$LSP --root $ROOT --json symbols Check --scope root
$LSP --root $ROOT --json symbols Check --scope deps

# 2. Class-qualified / иерархия
$LSP --root $ROOT --json symbols OSD_ObjectiveDispatch.Check
$LSP --root $ROOT --json symbols Check --class OSD_ObjectiveDispatch
$LSP --root $ROOT --json symbols Check --container OSD_ObjectiveDispatch
$LSP --root $ROOT --json symbols PlayerBase.Cast
$LSP --root $ROOT --json symbols ItemBase.Cast
$LSP --root $ROOT --json symbols Class.Check
$LSP --root $ROOT --json symbols OSD_QuestInstance.Cancel --module OneShotDevaliada
$LSP --root $ROOT --json symbols Check --kind method --limit 20

# 3. Обратная видимость (не должна сломаться!)
$LSP --root $ROOT references \
  src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14 \
  --enclosing --profile server
$LSP --root $ROOT implementation \
  src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 35 14 \
  --enclosing --profile server

# 4. Диагностика scope/дублей
$LSP --root $ROOT --profile client diagnostics \
  src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c
$LSP --root $ROOT --profile server diagnostics \
  src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c
$LSP --root $ROOT --profile server diagnostics \
  src/mods/tR_Custom/tR_Devaliada/4_World/BanditCamp/DM_OSD_QuestModule_Server.c
```

### 4.3. Ожидаемые результаты (acceptance)

- `symbols Check` (без фильтров): проектные exact `OSD_ObjectiveDispatch.Check` (base + modded в `tR_Custom`) идут **выше** exact dependency-символов; глобальность сохранена (unrelated-классы остаются в выдаче).
- `symbols Check --exact`: нет `CHECK_*` substring-констант; `--scope root` не содержит dependency URI; `--scope deps` не содержит проектных URI.
- `symbols OSD_ObjectiveDispatch.Check`: содержит `OSD_ObjectiveDispatch.Check` (origin plain + origin modded) и не содержит `JMPermission.Check`/`ExpansionZone.Check`; `PlayerBase.Cast`/`ItemBase.Cast` содержит `Class.Cast` с `parent:inherit` (модуль — vanilla/dependency); `Class.Check` — пусто + подсказка с `--container`/`--scope`/`implementation`.
- `--container OSD_ObjectiveDispatch` — только объявления ровно с `containerName == OSD_ObjectiveDispatch`; `--kind method` отсекает классы/поля/переменные; `--limit` режет до cap 200 на сервере; `--module OneShotDevaliada` отсекает legacy `OneShot`.
- **`references` на `OSD_ObjectiveDispatch.Check` по-прежнему возвращает 5 локаций**, включая обе в `OSD_ObjectiveDispatch_BanditCamp.c`; `implementation` возвращает `OSD_ObjectiveDispatch_BanditCamp.c:10`; `rename` (dry-run) базового метода показывает правки в зависимом `tR_Custom`.
- `diagnostics` для `OneShotDevaliada`/`tR_Custom` (client/server) — `0 errors/0 warnings` (как минимум без новых ошибок относительно baseline); legacy `OneShot` не создаёт duplicate ERROR для `OneShotDevaliada`; искусственный дубликат plain-класса в видимом scope (в unit/фикстуре) даёт ERROR на обоих объявлениях, а `modded`/неактивная `#ifdef`-ветка — нет.
- Unit/integration:
  - scope-граф: `OneShotDevaliada` не видит `OneShot`/`tR_Custom`; `tR_Custom` видит `OneShotDevaliada`; `OneShot` не видит `OneShotDevaliada`; dependencyRoots виден всем;
  - reverse scope: `references`/`implementation`/`rename`/call hierarchy из `OneShotDevaliada` включают `tR_Custom`;
  - profile-aware parent/member/duplicate resolution на `#ifdef/#else`-фикстурах и реальных dependency `Man`/`Transport`/`ExpansionAirdropContainerBase`;
  - `Class.Method`: `ItemBase.Cast` → `Class.Cast parent:inherit`; `Class.Check` → пусто/подсказка; override-цепочка `origin` + `parent:inherit`; modded предков; `--exact`/матчинг;
  - `workspace/symbol`: project-first при URI, лексикографически большем чем dep; cap после фильтров (проектный символ не теряется за 200 dependency); все фильтры/limit/module/kind; custom-команда и fallback CLI; JSON/batch;
  - `lsp_query.py` Python-тесты (`tools/test_lsp_query.py`) зелёные; Rust `cargo test` зелёный; `/opt/enf-lsp/lsp_query.py` синхронизирован с `tools/lsp_query.py`; `/opt/enf-lsp/enforce-script-lsp` обновлён атомарно с фиксацией sha256; LSP `--stdio` перезапущен.

---

## 5. Что НЕ делать (non-goals)

- Не убирать unrelated-классы из глобального `symbols Check` по умолчанию и не добавлять нестандартные поля в стандартный `workspace/symbol` (только через custom-команду/CLI).
- Не искать потомков в `Class.Method`/`--class`/`Class.Member`; для этого есть `implementation`/глобальный поиск.
- Не делать `--class` строгим exact-фильтром — для точного контейнера есть `--container`.
- Не фильтровать `references`/`implementation`/call hierarchy/`rename` только forward-scope'ом файла запроса — это теряет зависимые модули (`tR_Custom`).
- Не ломать существующие LSP-команды (`hover`/`goto`/`references`/`implementation`/`rename`) и их контракты; scope-фильтрация не должна менять identity-семантику references для одного и того же символа.
- Не трогать исходники модов `dayz-devaliada` (в т.ч. JSON квестов) в рамках реализации LSP-задачи; проверять на временных фикстурах/юнит-тестах.
- Не делать `push` в удалённый репозиторий; деплой — только после PASS/E2E/ревью (как в M4 плана).
