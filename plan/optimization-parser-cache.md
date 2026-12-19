# План оптимизации: парсинг, индекс и кэширование

**Проект:** форк `enforce-script-lsp` — Language Server Protocol (LSP) для Enforce Script
(DayZ / Enfusion), написан на Rust (`tower-lsp`).
**Дата:** 2026-12-19
**Статус:** план (ещё не реализовано, кроме уже сделанных замеров и быстрых оптимизаций).

---

## 1. Коротко о проекте

`enforce-script-lsp` — project-aware LSP-сервер для скриптов DayZ. Используется из VS Code
через локальное расширение (`editor/vscode`). Сервер:

- находит модули по `config.cpp` (префиксы `files[]`, `dir`, `defines[]`), включая
  dependency roots (ванильные скрипты DayZ, Expansion, COT, CF/Framework);
- строит кросс-файловый индекс символов (`SymbolIndex`): классы/поля/методы/функции/enum/
  typedef, иерархия наследования, `modded class`, module-приоритет при дублях имён;
- собирает usages идентификаторов (`by_usage`) и вычисляет scope-aware identity
  (`by_identity`: `g:`/`m:`/`l:`) для find-references;
- поддерживает профили defines `client` / `server` (`SERVER`), lenient-индекс по обоим
  профилям (навигация видит обе ветки `#ifdef`), hot reload `config.cpp`, live-переключение
  профиля;
- делает семантическую проверку (типы присваиваний/аргументов/возвратов, несуществующие
  члены, дубли, `typename`), линтер (`Formula too complex`, тернарник, `ToLower` в
  конкатенации и т.п.) и валидацию `.layout`/`.styles`;
- отдаёт hover/goto/references/completion/document symbols/semantic tokens/folding.

Основные файлы:
- `src/workspace.rs` — discovery `config.cpp`, `compiled_dirs`, `defines_for`, preload-defines,
  `.styles`;
- `src/lexer.rs` + `src/parser.rs` — Enforce Script lexer/parser с `#ifdef`-препроцессором;
- `src/index.rs` — `SymbolIndex`, `FileIndexData`, `build_lenient`, `resolve_identities`,
  `environment_for_uri`;
- `src/semantic.rs` — `SemanticAnalyzer`, `GlobalEnvironment`, проверки типов/членов;
- `src/lsp.rs` — LSP-сервер, жизненный цикл, диагностика/навигация, reindex/workspace rebuild;
- `src/perf_log.rs` — JSONL-лог фаз (старт/анализ/индексация);
- `src/layout.rs` — валидатор `.layout`;
- `docs/`, `feedback/`, `plan/` — документация, разбор фидбэка, планы.

---

## 2. Основная функция и характер нагрузки

### 2.1 Что приложение делает чаще всего

LSP — долгоживущий процесс на окно редактора. По частоте вызовов:

1. **Редактирование документа (`didOpen` / `didChange`) — самый частый путь.**
   Синхронизация текстовая FULL: на каждое изменение приходит весь текст файла.
   `analyze_document_impl` выполняет:
   - лексинг (+ preprocessor);
   - парсинг в AST;
   - сборку `GlobalEnvironment` из `SymbolIndex` (`index.environment_for_uri`);
   - семантический анализ + линтер;
   - публикацию диагностик.
   Дополнительно через 400 мс дебаунса: reindex изменённых файлов в `SymbolIndex`
   и повторный анализ **всех** открытых документов.

2. **Запросы навигации/подсказок по мере движения курсора:**
   `hover`, `goto definition`, `references`, `completion`, `document_symbol`,
   `semantic_tokens`. Они читают уже построенный индекс/symbol table.

3. **Холодный старт LSP (при открытии окна/рестарте сервера):**
   - `initialize()` — discovery `config.cpp` по проекту и dependency roots, preload
     `#define`, `.styles`;
   - `initialized()` — построение workspace для client/server профилей и **полный**
     `SymbolIndex::build_lenient`: обход всех `.c`, чтение, лекс/парс (файл может
     парситься дважды — под client и server defines), сборка символов/usages,
     merge, `resolve_identities`;
   - повторный анализ документов, открытых пока индекс строился.

4. **Изменение `config.cpp` / `.styles`** — полный rebuild workspace + индекса
   (debounced 400 мс) и reanalyze открытых документов.
   **Переключение профиля** — rebuild workspace + reanalyze.

### 2.2 Характер нагрузки

- **Read-heavy / CPU-bound на старте:** большая статическая база зависимостей
  (ваниль + Expansion + COT + CF) ~5 400 `.c`-файлов; проект пользователя — ~300
  файлов и меняется часто. Большинство файлов зависимостей не меняются между
  запусками.
- **Очень много символов/usages:** на `dayz-devaliada` — ~61 856 имён в `by_name`
  (~101 308 symbol occurrences), ~819 514 usages, ~146 016 identity-ключей.
- **Повторяемая тяжёлая работа на каждое действие пользователя:** в текущей
  реализации `GlobalEnvironment` пересобирается **на каждый** `analyze_document`
  (открытие файла, каждая правка, reanalyze).
- **Периодический reindex:** после правки файла индекс обновляется и все открытые
  документы переанализируются; `config.cpp`-события запускают полную пересборку.
- **Память:** индекс хранит все определения и usages всех файлов (включая
  зависимости) в памяти процесса.

### 2.3 Замеры текущего состояния (release, `dayz-devaliada`)

До оптимизаций (логи `/var/logs/enforce-script-lsp/`, `perf_log.rs`):

| Фаза | Время | Детали |
|---|---:|---|
| `initialize` (workspace discovery) | ~0.20 с | `load_dep_configs` ~127 мс, preload ~30 мс, styles ~24 мс |
| `ws.derive` (второй профиль) | ~30 мс | после быстрой победы — derive вместо полного скана |
| `idx.parse` wall | ~0.93–1.15 с | 5715 файлов, 7216 parse-попыток, 1501 дубль-парсинг, 4214 файлов без `#` (парсятся один раз), 8 потоков |
| `idx.parse` суммы CPU | lex ~1.2–1.6 с, parse ~1.3–1.7 с, collect ~0.42–0.49 с | по всем потокам |
| merge (`apply_file_data`) | ~0.34–0.41 с | после фикса квадратичной дедупликации (было 10.5 с в debug) |
| `idx.identities` | **~0.87–0.93 с** | 819 514 usages, 146 016 identity-ключей, один поток |
| `env_ms` в `doc.analyze` | **~185–200 мс на документ** | пересборка `GlobalEnvironment` из ~101k символов на каждый анализ |
| `startup.ready` (release) | **~2.66 с** (без открытых док-в; ~3.0 с с одним открытым) | до ближайших оптимизаций было ~8.8 с |

Также замечено: `didOpen` до готовности индекса запускает debounced reindex,
который делает дополнительный reanalyze; после индекса открытый документ
анализируется ещё раз.

### 2.4 Ранжирование узких мест

1. **`env_ms` (~200 мс на каждый `analyze_document`)** — главный тормоз
   интерактивности (правка → диагностика; открытие файлов; reanalyze всех
   открытых документов). Кэшируется в памяти почти без риска.
2. **`idx.identities` (~0.9 с)** — почти целиком из-за 819k usages, ~90% которых
   находятся в dependency roots; к тому же резолв однопоточный.
3. **`idx.parse + merge` (~1.3–1.6 с)** — холодный парсинг 5.7k файлов;
   частично лечится persistent-кэшем и уменьшением дубль-парсинга (1501 файл с
   препроцессорными директивами).
4. **`ws.build` (~0.2 с)** — discovery/чтение `config.cpp` зависимостей и
   `.styles`; второй профиль уже ~30 мс после `derive`.

---

## 3. План решения

Порядок выбран так, чтобы сначала убрать самую заметную интерактивную задержку
и уменьшить объём индекса, а затем добавить дисковый кэш уже на «похудевшем»
индексе.

### Этап 1. In-memory кэш `GlobalEnvironment` (сейчас в приоритете)

**Проблема:** `analyze_document_impl` на каждый вызов делает
`index.environment_for_uri(uri)`, которая заново проходит все имена `by_name`
(~62k ключей / 101k вхождений), сортирует, обрабатывает дубли классов и клонирует
члены/типы/параметры в новый `GlobalEnvironment` (~200 мс).

**Решение:**
- `SymbolIndex::environment_for_uri` оставить как API (тесты/утилиты), добавить
  метод получения ключа кэша / `Arc`-версию:
  - определить, есть ли в индексе конфликтующие plain-классы (`plain.len() > 1`).
    Если конфликтов нет — `preferred_module` не влияет на результат, ключ
    кэша `None` (одно окружение на весь индекс, независимо от модуля).
    Если конфликты есть — ключ = `preferred_module` (или нормализованный ключ
    только для модулей, участвующих в конфликтах; чтобы не плодить копии
    окружения на каждый модуль).
  - метод `environment_shared_for_uri(uri) -> Arc<GlobalEnvironment>` либо
    вычисление `preferred_key` + `environment_shared(preferred_key)`.
- В `Backend` (или в `SymbolIndex`) кэш:
  `RwLock<HashMap<EnvironKey, Arc<GlobalEnvironment>>>` + `index_generation:
  AtomicU64`. При каждом изменении индекса (`initialized` установка индекса,
  `schedule_reindex`, `schedule_workspace_rebuild`, удаление/изменение файла)
  увеличивать поколение и/или очищать кэш.
- `SemanticAnalyzer`: хранить `Arc<GlobalEnvironment>` вместо владения
  `GlobalEnvironment`:
  - оставить `set_global_environment(GlobalEnvironment)` как обёртку для тестов
    (`Arc::new(env)`), добавить `set_global_environment_shared(Arc<GlobalEnvironment>)`;
  - внутри обращение через `self.global_env` (Deref у `Arc` неявный).
- В `analyze_document_impl`: получать `Arc` из кэша, не клонировать окружение.
- Логировать в `doc.analyze`: `env_cache_hit` / `env_ms` (уже есть `env_ms`).

**Ожидаемый эффект:** `env_ms` 185–200 мс → практически 0 на повторных
документах/правках; при старте — один раз ~200 мс на нужный вариант окружения
(затем hit). После индекса reanalyze открытых документов перестаёт умножать
задержку на их количество.

**Риски/контроль:**
- корректная инвалидация при любом изменении `by_name`/`class_parents`/members
  (включая `remove_file` + `index_text` и полный rebuild);
- память: держать `Arc` только по фактически запрошенным ключам; при отсутствии
  дублей классов — один экземпляр;
- тесты: `environment_for_uri` должен возвращать те же результаты; новые тесты
  на кэш-хит/инвалидацию после `index_text` и `remove_file`.

**Критерии приёмки:** `doc.analyze.env_ms` на повторном анализе < 1 мс;
`reanalyze_open` на несколько открытых документах растёт линейно только по
parse/semantic, не по env; все unit/E2E проверки диагностики/hover/goto
проходят без изменений.

---

### Этап 2. Usages только для проекта + параллельный `resolve_identities`

**Проблема:** `by_usage`/`by_identity` собираются для всех файлов, включая
5 397 файлов dependency roots (ваниль/Expansion/COT/CF), хотя:
- usages нужны только для `find-references` (hover/goto/diagnostics используют
  `by_name`/`by_local_types`/`GlobalEnvironment`);
- ~819k usages и 0.9 с `resolve_identities` — в основном вклад зависимостей;
  также растёт память и время `collect_usages` при парсинге.

**Решение 2a — не собирать usages зависимостей:**
- при обходе файлов в `build_lenient` различать compiled-файлы проекта и файлы
  dependency roots (уже есть отдельные проходы `compiled_dirs` и
  `dependency_roots`; можно передавать флаг `collect_usages: bool` в
  `index_file_lenient`).
- в `index_file_lenient` для dependency-файлов:
  - не вызывать `index_program_into`-часть `collect_usages` (или передавать
    флаг в `index_program_into`);
  - не сохранять `by_local_types` (нужны только для resolve usages);
  - символы/классы/параметры по-прежнему индексируются полностью — hover/goto/
    diagnostics/типы работают как раньше.
- для `IndexedUsage`/`by_usage` остаются usages файлов проекта (`compiled_dirs`)
  и, при необходимости, открытых файлов из `didOpen`/`didChange` (для
  `index_text` сохранять usages, так как пользователь работает с открытым
  файлом).
- **Компромисс:** `find-references` по символу больше не будет показывать
  использования внутри ванильных/зависимостных файлов; использования в проекте
  (включая ссылки на ванильные типы) остаются и резолвятся через `by_name`
  всего индекса. Если это когда-нибудь понадобится — опция
  `indexDependencyUsages: true` или ленивый проход по зависимости только на
  запрос `references` (отдельный этап, не сейчас).
- проверить, что `by_local_types` для dependency-файлов не используется больше
  нигде, кроме `resolve_identities` (по grep — только там).

**Решение 2b — параллельный `resolve_identities`:**
- текущий проход одним потоком идёт по `self.by_usage.values()` и пишет в
  общий `by_identity`.
- разбить usages на чанки (например, по именам/ключам `by_usage`, отсортированным
  для детерминизма), в `std::thread::scope` резолвить параллельно
  (используется только read-only `ResolveContext`, `by_local_types`,
  `by_usage`); каждый поток строит локальную `HashMap<String, Vec<(String, Span)>>`,
  затем детерминированный merge в `by_identity` (в порядке отсортированных
  ключей/чанков).
- сохранить одинаковый результат и тесты identity; после 2a объём usages падает
  в ~10–15 раз, параллелизм добьёт оставшееся (ожидаемо 0.9 с → <0.05–0.1 с).

**Ожидаемый эффект:**
- `usage_count` с ~819k до ~50–100k (зависит от проекта);
- `idx.identities` ~0.9 с → десятки миллисекунд;
- меньше время `collect_usages` и память;
- `parse_wall` немного уменьшается (меньше AST-обходов на dependency-файлах).

**Критерии приёмки:** unit-тесты `identity_tests`/`collect_usages` зелёные;
новый тест: usages из dependency-файлов не собираются, из compiled-файлов
собираются; find-references по символу проекта находит проектные usages;
лог `idx.identities` с новыми числами; `idx.parse`/`doc.analyze` не сломаны.

---

### Этап 3. Persistent (дисковый) кэш индекса

**Цель:** убрать повторный парсинг/merge/identity-резолв при запуске, когда
файлы и настройки не изменились. К этому этапу индекс уже меньше (этап 2).

**3.1. Что кэшировать**
- Вариант A (рекомендуемый по эффекту и простоте): **снимок `SymbolIndex`**
  (или его сериализуемая часть: `by_name`, `class_parents`, `by_usage`,
  `by_local_types`, `module_by_uri`, `class_decl_parents`, `by_identity`) для
  всего workspace/профиля.
- Вариант B (инкрементальный): **per-file `FileIndexData`** (символы, class ops,
  usages, local types) + manifest; больше кода на загрузку/валидацию, но
  переживает правку одного файла без полного парсинга зависимостей.
- Практичный гибрид:
  - в manifest хранить записи по файлам: путь, `mtime_ns` (или размер + mtime),
    hash активного набора defines, `schema_version`;
  - кэшировать dependency roots как единый «снимок зависимостей» (они почти
    никогда не меняются) + per-file записи для проекта/изменённых файлов;
  - при полностью совпавшем manifest — fast path: загрузить готовый индекс
    (Вариант A);
  - при частичном изменении — загрузить неизменные фрагменты, перепарсить
    только изменённые/новые/удалённые файлы и пересчитать identities (уже
    быстрые после этапа 2).

**3.2. Ключ и инвалидация**
- Ключ workspace: `schema_version` LSP + версия формата кэша + `root` +
  dependency root paths + итоговые `default_defines`/`clientDefines`/
  `serverDefines` + содержимое/метаданные `config.cpp`/preload-файлов, влияющих
  на `compiled_dirs`/defines.
- Для каждого файла: путь + `(mtime, size)` (при сомнении — content hash;
  хэш надёжнее на файловых системах с грубым mtime).
- Любое изменение `config.cpp`/defines инвалидирует весь профиль; изменение
  отдельного `.c` — только его запись (или fast-path miss).
- Кэш-версия несовместима/битая/частично записана → молча fallback на полную
  сборку, файл перезаписывается.
- Атомарная запись: `.tmp-<pid>-<ts>` → rename; чтение устойчиво к отсутствию
  или частичному файлу; несколько окон VS Code не должны затирать друг друга
  (уникальные tmp + rename; при коллизии — одна из записей побеждает).
- Хранить вне репозитория: `/var/cache/enforce-script-lsp/` или
  `$XDG_CACHE_HOME/enforce-script-lsp/` по хэшу workspace; в тестах — temp
  каталог (не трогать реальный кэш).

**3.3. Сериализация**
- `serde` уже есть; бинарный формат компактнее/быстрее JSON: `postcard` или
  `bincode` (добавить зависимость; проверить сборку офлайн/вендоринг).
- Для хранения нужны `Serialize`/`Deserialize` на:
  - `Symbol`, `SymbolKind`, `TypeRef`, `Span`, `Position` (`Span/Position`
    уже сериализуются), `IndexedSymbol`, `IndexedUsage`, `UsageRole`,
    `GlobalEnvironment` (если решим кэшировать и его);
  - `Parameter` содержит `default_value: Option<Expression>` — для кэша
    достаточно полей `modifiers`, `type_ref`, `name`, `span`; `default_value`
    не используется после индексации (signature уже отформатирована в
    `Symbol.signature`; `collect_usages` по дефолтам выполняется только при
    индексации). Ввести cache-DTO для `Parameter` без `Expression` либо
    добавить сериализацию только для нужных вариантов AST (не тащить весь AST
    в кэш).
- Записывать `schema_version`/`format_version`; при несовпадении — сброс.

**3.4. Интеграция в старт**
- `initialized`:
  1. построить `Workspace` (быстро, ~0.2 с; включает discovery конфигов/defines/styles)
     и вычислить fingerprint;
  2. попытаться загрузить кэш: событие `cache.lookup`/`cache.hit`/`cache.miss`
     с `load_ms`, `bytes`;
  3. hit → установить индекс, инвалидировать in-memory env-кэш, при
     необходимости один раз построить env; miss/частичный → `build_lenient`
     (как сейчас) и записать кэш;
  4. логировать `cache.save_ms`, `cache.save_bytes`, `cache.hit`.
- Инкрементальный reindex после `didChange`: обновлять/инвалидировать запись
  файла (или просто помечать кэш stale и перезаписать при следующем запуске;
  запись на каждое сохранение не должна блокировать UI — делать в фоновом
  потоке/дебаунсе).

**Ожидаемый эффект (оценка, уточнить замером):** тёплый старт без изменений —
workspace ~0.2 с + загрузка снимка (зависит от формата/размера; цель ≤0.3–0.5 с)
+ первый env build (после этапа 1) ~0.2 с → суммарно ориентировочно
**~0.6–1.0 с** против текущих ~2.7 с (и против ~8.8 с до быстрых побед).
Холодный первый старт остаётся ~2.5–2.7 с (или быстрее за счёт этапа 2).

**Риски:** размер кэша и скорость загрузки (замерить; если снимок большой —
оставить только dependency snapshot + парсить ~300 проектных файлов);
ложная валидность при внешних изменениях файлов (mtime/size → при
неуверенности content hash); конкурентная запись; необходимость держать формат
в синхроне с `schema_version`; не блокировать старт ошибками I/O.

---

### Этап 4. Дополнительные улучшения парсинга/workspace

После этапов 1–3 — по логам, если останутся заметные доли:

1. **Меньше дубль-парсинга профилей (1501 файл).**
   Сейчас файл без `#` парсится один раз; файлы с `#ifdef` (включая
   `#ifdef EXPANSIONMODAI`, одинаковый в обоих профилях и `#ifdef SERVER`,
   различающийся) парсятся дважды. Можно предварительно сканировать директивы
   (`#if/#ifdef/#ifndef/#else/#endif/#define/#undef`) и имена в условиях:
   если ни одна директива не зависит от defines из симметрической разницы
   client/server наборов — парсить один раз. Добавить в лог
   `duplicate_parses_skipped_by_directive_scan`.
2. **Workspace discovery (~0.2 с):**
   `parse_config` компилирует `Regex` на каждый конфиг — заменить на
   `OnceLock`/`LazyLock` статические regex; при необходимости кэшировать
   разбор `config.cpp`/preload по mtime (в manifest дискового кэша).
3. **`parse_wall`/lexer:** профилировать после этапа 2/3; при необходимости —
   инкрементальный лексинг/парсинг открытого файла (сейчас FULL sync заново
   парсит весь документ; для обычных файлов проекта ~1–5 мс, не критично).

---

## 4. Порядок работ и критерии готовности

1. **Этап 1 (env-кэш)** — самый быстрый выигрыш для интерактивности.
   - тесты: unit + E2E `dayz-devaliada` (диагностика/hover/goto);
   - метрика: `doc.analyze.env_ms` hit < 1 мс; `reanalyze_open` без env-доминанты.
2. **Этап 2 (usages / parallel identities)** — убрать ~0.9 с и лишнюю память.
   - метрика: `idx.identities` << 0.9 с, `usage_count` радикально меньше;
   - проверить `find-references` (unit + E2E), зафиксировать изменение
     семантики для dependency usages в документации/настройке.
3. **Этап 3 (disk cache)** — тёплый старт.
   - метрика: `cache.hit` + `startup.ready` (цель ≤1 с на текущем workspace);
   - тесты инвалидации: правка `.c`, изменение `config.cpp`/defines, смена
     профиля, битый/старый формат кэша, параллельные процессы;
   - fallback на полную сборку обязателен.
4. **Этап 4** — по результатам логов.

Общая проверка после каждого этапа:
- `cargo test` (все unit-тесты);
- E2E через `lsp_query.py` на `dayz-devaliada`: `OSD_QuestModule.c`,
  `InspectMenuNew.c`, `InspectChatCommand.c` → 0 errors/0 warnings;
- сравнение логов `perf_log` (старт, `doc.analyze`, `reindex`) до/после;
- деплой release в `/opt/enf-lsp/enforce-script-lsp` атомарно (`cp .new && mv`)
  + перезапуск LSP-процессов.

---

## 5. Что уже сделано (контекст)

- `src/perf_log.rs` + инструментация `lsp.rs`/`index.rs`/`workspace.rs`:
  JSONL-логи в `/var/logs/enforce-script-lsp/` (override `ENFORCE_LSP_LOG_DIR`,
  fallback `/tmp/enforce-script-lsp/logs/`), события `ws.build`, `ws.derive`,
  `idx.workspaces`, `idx.parse` (+ `slowest`), `idx.identities`, `idx.total`,
  `doc.analyze`, `reanalyze_open`, `reindex`, `ws.rebuild`, `profile.switch`,
  `startup.ready`.
- Быстрые победы (commit `b08d236`):
  - workspace строится 1 раз + `derive_with_default_defines` для второго
    профиля (было 3 полных обхода);
  - файлы без `#`-директив парсятся один раз (4214 из 5715);
  - параллельный парсинг (scoped threads, до 8 потоков) и O(n) merge вместо
    квадратичной дедупликации;
  - release-старт на `dayz-devaliada`: **~8.84 с → ~2.66 с** (index ready).
- Ещё не сделано: этапы 1–4 из этого плана (env-кэш, usages/identities,
  disk cache, дополнительные улучшения).

---

## 6. Статус реализации (2026-12-19)

Реализованы этапы 1–4 (с корректировками по ревью):

- **Этап 1 — env-кэш:** `Arc<GlobalEnvironment>` в `SemanticAnalyzer`; `Backend::env_cache`
  (LRU 16, single-flight под mutex, ключ нормализован: `None`, если нет дублирующихся plain
  классов, иначе только конфликтующий модуль); `index_generation` + `file_env_signature`
  (body-only правки не инвалидируют окружение; изменения объявлений/иерархии/модуля —
  инвалидируют). В логах: `env.build`, `doc.analyze.env_cache_hit/env_ms`.
- **Этап 2a — usages:** `indexDependencyUsages` (default `false`; опция в extension,
  `lsp_query.py`, launch config). Для dependency roots usages/local_types не собираются;
  for open dependency files usages collecting while open, `did_close` returns to on-disk
  policy (`dep_close_reindex`). Reindex открытых файлов использует `index_text_multi` по
  обоим профилям defines (иначе терялись символы второй ветки `#ifdef`); сохраняется
  `module_by_uri`. 2b (параллельный resolve_identities) не понадобился: после 2a release
  `idx.identities` ~0.13 с (было ~0.9 с).
- **Этап 3 — disk cache:** dependency-only snapshot (`src/cache.rs`), собственный бинарный
  формат, FNV-1a checksum, fingerprint (format version, `indexDependencyUsages`, roots, оба
  набора defines, configs, mtime/size dependency-файлов), content-addressed путь в
  `$XDG_CACHE_HOME/enforce-script-lsp` (fallback `~/.cache/...`), atomic rename, eviction (5
  файлов на workspace), fallback на полную сборку при любой ошибке, `cacheEnabled` /
  `ENFORCE_LSP_CACHE=0`. Снимок на `dayz-devaliada`: **10.96 МБ**, load **~76 мс** release.
  Правка во время загрузки: `initialized` применяет pending dirty-правки поверх индекса до
  установки и reanalyze; `schedule_reindex` не очищает `dirty`, пока индекса нет.
- **Этап 4:** статические `Regex` (`LazyLock`) для `config.cpp`; консервативный текстовый
  scan define-имён из симметрической разницы профилей (1501 duplicate parse → 318);
  `RequestLogGuard` для latency запросов; `rss_mb`; `tools/perf_report.py`.

Замеры release (`dayz-devaliada`, 61856 indexed symbols, 54 543 usages):
- **cold cache** (первый запуск, с открытым документом): `startup.ready` ~1.8 с, без открытого
  документа ~1.47 с (parse_wall ~1.0 с, merge ~0.18 с, identities ~0.13 с, env build ~0.2 с);
- **warm cache**: `startup.ready` ~0.62 с (cache load ~76 мс, parse project ~74 мс,
  merge ~149 мс, identities ~134 мс);
- до оптимизаций было ~8.84 с, после быстрых побед (b08d236) — ~2.66 с.

Тесты: `cargo test` — 231 passed, 0 failed, 1 ignored.
