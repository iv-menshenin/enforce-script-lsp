# Журнал решений и ограничений (`enforce-script-lsp`)

Короткие записи о принятых развилках, чтобы новые агенты не переоткрывали их заново.
План и требования по последней крупной задаче:
[`docs/plans/workspace-symbols-scope-and-class-hierarchy.md`](plans/workspace-symbols-scope-and-class-hierarchy.md),
[`docs/plans/workspace-symbols-scope-and-class-hierarchy-requirements.md`](plans/workspace-symbols-scope-and-class-hierarchy-requirements.md).

## Visibility scope (модули и `requiredAddons`)

- **Решение.** Модуль файла = ближайший `config.cpp` вверх по директории. Input scope файла =
  `{module} ∪ transitive(requiredAddons) ∪ dependencyRoots`; файлы вне `config.cpp` — fallback
  на полный scope. Reverse scope = `{module} ∪ dependent modules` (модули, чей closure содержит
  `module`) `∪ dependencyRoots`. Для `references`/`implementation`/call hierarchy/`rename`
  используется union input+reverse от **модуля объявления** (база `OneShotDevaliada` видит
  `tR_Custom`; unrelated sibling `OneShot` не видит). Без файла (`workspace/symbol`) — все
  проектные модули + `dependencyRoots`.
- **Почему.** `requiredAddons` задаёт реальную видимость модулей в монорепозитории; глобальный
  env маскировал отсутствующие зависимости и legacy-копии, а forward-only scope терял
  override/usages в зависимых модах.
- **Проверка.** `src/workspace.rs` (`ModuleScope`, `input_scope_for_path`,
  `reverse_scope_for_module`, `symbol_query_scope_for_module`), тесты графа
  `OneShot`/`OneShotDevaliada`/`tR_Custom`, E2E `references` 5 локаций (включая `tR_Custom`).

## Дубликаты plain-классов

- **Решение.** ERROR на объявлениях в видимом активном профиле: project+project (включая
  одностороннюю зависимость `A requires B`, scope = `symbol_query_scope_for_module`) — на
  обоих; project+dependency — только на проектном; dependency+dependency — без диагностик;
  вне `config.cpp`/нескомпилированные — без шума. `modded class` и взаимоисключающие
  `#ifdef`-ветки не дубли. Сравнение URI — через `same_uri` (percent-encoding `%40` vs `@`).
- **Почему.** Enforce не допускает два plain-класса с одним именем в одной области видимости;
  старые дубли в `dayz-devaliada` (`OneShot` vs `OneShotDevaliada`/`tR_Custom`) лежат в
  независимых dependency-вселенных и не конфликтуют.

## `Class.Method` / `--class` / `--container`

- **Решение.** `A.Method` ≡ `--class A` + имя: объявления в `A` (plain `origin:inherit`,
  modded `origin:modded`), затем все предки по effective `extends` до неявного `Class`
  (`parent:inherit`/`parent:modded`, от ближайшего к дальнему). Вниз к потомкам не идём.
  `Class` — standalone: только сам `Class` + `modded class Class`. Класс матчится точно
  (case-insensitive), член — обычный `exact/prefix/substring` (exact первым), `--exact` —
  только точное имя. `--container` — строгий `containerName` без иерархии; `--class` +
  `--container` — ошибка. Без файла при дубликатах класса — per-module scopes с меткой
  `module`, `--module` сужает. Классификация `inherit|modded` — по span члена внутри
  `modded`-декларации класса (plain+modded в одном файле работают).
- **Почему.** `ItemBase.Cast` реально резолвится в `Class.Cast`; показывать предков полезно,
  потомки — шум (для них `implementation`/глобальный `symbols`). `Class.Check` не должен
  превращаться в глобальный поиск по всем классам.
- **Ограничение.** `--class` для enum не поддерживается (используй dotted `Enum.Variant` —
  fallback на глобальный поиск); `symbols View --container Enum` не найдёт вариант, т.к.
  indexed имя квалифицированное `Enum.View`.

## `workspace/symbol` и CLI

- **Решение.** Стандартный `workspace/symbol` возвращает только `SymbolInformation[]`
  (project-first ранжирование `(match_quality, origin, name, uri, pos)`, cap 200 после
  фильтров, `Class.Method`-семантика, без extra-полей/hint). Расширенные фильтры
  (`scope/class/container/module/exact/kind/limit`) и поля
  (`origin/module/relation/declaration/hint`) идут через `workspace/executeCommand`
  `enforceScriptLsp.workspaceSymbols` (валидация → JSON-RPC `invalid_params`).
  CLI использует custom-команду при **любом** расширенном флаге, включая `--limit`, и для
  dotted `Class.Method`; голый `symbols <query>` — стандартный запрос. Fallback на старый
  сервер — с `warning` (cap 200 мог отрезать; `--class` деградирует до exact-container).
- **Почему.** Не ломать LSP-клиенты; дать CLI/агентам воспроизводимые фильтры/классификацию.
- **Деплой.** После деплоя бинарника синхронизировать `/opt/enf-lsp/lsp_query.py` с
  `tools/lsp_query.py` (иначе агенты не увидят новые флаги).

## Профили и layered env

- **Решение.** Индекс хранит client/server-маски объявлений/usages/class-parent ops/decl
  parents/templates/aliases (кэш формата **v7**); `class_parents` — per-profile; навигация в
  неактивной `#ifdef`-ветке использует alt-профиль. Scoped occurrences для
  references/rename/call hierarchy резолвятся в query scope+профиле через `by_usage` +
  переиспользуемый `ScopeView` (`*_in_scope_with_view`), а не из глобального `by_identity`
  (legacy/тесты; `resolve_identities`/`ensure_identities` не вызываются из build/LSP).
- **Layered env:** общий dependency-base `Arc<GlobalEnvironment>` на профиль + маленький
  project-overlay на scope (только видимые non-dependency occurrences; `masked_classes`
  скрывает base-plain, но сохраняет разрешённые dependency `modded class`-члены;
  semantic — через accessor-методы, pub-поля = overlay). Кэш: base once per profile,
  overlay LRU 16 ключ `(module, profile)`. Reanalysis открытых документов сортируется по
  модулю, устаревший debounced reindex делает early-abort.
- **Почему.** Полный env на каждый `(module, profile)` давал 1500+ сборок по ~190 мс и
  batch wall ×120; layered держит batch ~2–3 с и RSS ±10%.
- **Ограничение.** В base dep-vs-dep duplicate plain-классы (в одном профиле) выбираются
  детерминированно по URI без preferred-module tier; в текущих репозиториях таких дублей
  в активном профиле нет (они `#ifdef`-взаимоисключающие). При появлении — расширять base
  выбором по tier.

## Перенос строки в выражении Enforce (`||`/`&&`)

- **Решение.** Lint-правило `line-break-around-logical-operator` (ERROR): `||`/`&&` в начале
  новой строки (leading) или в конце строки перед переносом (trailing) недопустимы — Enforce
  завершает выражение переводом строки; сообщение предлагает оставить выражение на одной
  строке или цепочку `if`. Парсер LSP остаётся толерантным (newline = whitespace), правило
  живёт в `src/lint.rs` по токенам (как `line-break-after-dot`). Переносы внутри списков
  аргументов после `(`/`,` не флагуются.
- **Калибровка (DayZServer 1.30, 40 кейсов):** ошибки компиляции дают `||`/`&&` leading и
  trailing, ведущие `+`/`==`, и варианты в скобках (`return (a\n || b);`,
  `if (a\n || b)`, `return (a ||\n b);`) — скобки не спасают. Компилируются: выражение на
  одной строке; многострочные вызовы с переносом после `(` или `,` (`C(a,\n b || a)`,
  `C(\n a)`), `if (\n a || b)`; многострочные array-инициализаторы после `=`. Оператор в
  конце строки (`return a ||\n b;`) тоже НЕ является обходом (вопреки исходному фидбэку).
  Артефакты: `docs/research/enforce-expression-newline-calibration.md`.
- **Почему lint, а не парсер.** Новые terminator-правила в парсере дали бы каскады
  «Broken expression»/неверные AST на ванильных/репозиторных файлах и могли бы сломать
  навигацию; lint точно указывает строку оператора и не меняет парсинг/индекс.

## Non-moddable engine classes (калибровка 274)

- **Решение.** Собрать эмпирический список классов, для которых Enforce-компилятор
  отвергает `modded class` (`Engine class 'X' cannot be modded.`), для модулей
  `3_Game`/`4_World`/`5_Mission` DayZ 1.30. Список из 274 имён лежит в
  `src/non_moddable.rs`; `DEFAULT_NON_MODDABLE_CLASSES` ссылается на него,
  `nonModdableClasses` расширяет его. Проверка перенесена в `Parser::parse_class`:
  при `modded` + non-modable класс добавляется recoverable critical parse error
  `Engine class 'X' cannot be modded at line N` в `parser.errors` (AST строится
  дальше; LSP публикует его как `DiagnosticSeverity::ERROR`). Это не lint и не
  `modded_class_diagnostics` (там остаётся только module mismatch).
- **Методика.** Из vanilla-классов 3 модулей вычтены known-moddable из рабочих модов
  (442); эвристика (`proto`/private ctor, 197 протестировано → 185 non-moddable) +
  адаптивный полный прогон (5972 класса, 6 воркеров, batch 10 с переключением на
  индивидуальные при `bad_rate ≥ 0.5` и обратно при `≤ 0.15`) ещё 89 → **274**.
  Скрипт: `tools/e2e/discover_non_moddable.py`; отчёт:
  `docs/research/enforce-non-moddable-classes.md`.
- **Вне скоупа.** 141 `other_error`: 129 классов из неактивных server `#ifdef`-веток
  (`Unknown type`), 10 шаблонных (`Wrong number of template parameters`), 1 `Liquid`
  (`Method 'GetLiquidConfigProperty' is private`); их moddability не подтверждена.
- **Почему парсер, а не lint/отдельная проверка.** Ошибка должна быть критической
  (ERROR) и приходить на этапе разбора дерева во всех местах фидбэка, но не
  прерывать разбор (иначе теряется AST/навигация). Source of truth для компилятора —
  реальный DayZServer 1.30, поэтому список калиброванный, а не эвристический.

## Известные обоснованные отличия диагностики

- **botorama `src/loadout/4_World/dmLoadoutApplier.c:84,259`**: 4 warning (`Unknown type` +
  `Undefined identifier` `dmAISurvivorBase`) в обоих профилях. `dmAISurvivorBase` объявлен в
  `src/core` (`dmBotorama_Core`), но `src/loadout/config.cpp` `requiredAddons` =
  `dmBotorama_Cons`, `dmBotorama_Reg` (без Core; Core зависит от Loadout). Новый input scope
  честно показывает отсутствие зависимости; правка конфигов botorama — вне LSP-задачи.

## Процесс

- Фидбэк и планы — в `feedback/` и `docs/plans/`; перед крупными изменениями фиксировать
  requirements/план, после — обновлять «Что сделано» и `feedback/index.md`.
- Регрессия: `tools/e2e/check_regression.py` (old-vs-new diagnostics + perf по репозиториям);
  E2E-прогоны и baseline-локации — в `/tmp/opencode/e2e-*` (или в `tools/e2e/`).
- Не коммитить фичу без PASS E2E/ревью; при деплое фиксировать sha256 бинарника и CLI,
  перезапускать старый `--stdio` процесс.

## Hover doc-комментарий (godoc-подобный)

- **Решение.** Hover после сигнатуры добавляет doc-комментарий над объявлением через
  разделитель `---`. Эвристика: непрерывный `/* ... */` блок или последовательные `//`
  строки без пустой строки-разрыва; строки `[Attribute]` и preprocessor (`#...`) между
  комментарием и объявлением пропускаются; пустая строка — разрыв. Маркеры/ведущие `*`
  снимаются, пустые/декоративные блоки не показываются; лимит 20 строк / 2 КБ с `…`.
  Комментарии не хранятся в индексе/кэше (формат кэша не менялся); для открытого файла
  берётся `DocumentData.text`, для остальных объявлений (index/dependency roots) исходник
  читается лениво при hover. Без комментария формат hover прежний.
- **Почему.** В DayZ/Expansion API-контракты часто описаны в `/** ... */` над объявлением
  (например, `Class.Cast` в `1_core/proto/enscript.c`); hover с комментарием экономит
  переход в исходник. Ленивое чтение не раздувает индекс и не требует bump кэша.
- **Наследование комментария.** Если у выбранного override-объявления своего doc-комментария
  нет, hover идёт по `view.ancestry_chain(class)` (ближайший предок → ... → `Class`) и берёт
  комментарий одноимённого члена того же kind; показывается с пометкой `_(from Class)_`.
  Свой комментарий приоритетен и идёт без пометки; для `local`/`global`/`class` подъёма нет.
  Пример: `GetCallQueue` в проекте резолвится в `DayZGame.GetCallQueue` (без комментария) →
  показывается комментарий `CGame.GetCallQueue` (`_(from CGame)_`).
- **Ограничение.** Комментарий может быть устаревшим относительно тела функции — поведение
  всё равно проверять по коду.
