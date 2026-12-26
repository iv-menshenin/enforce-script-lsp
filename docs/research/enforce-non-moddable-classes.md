# Non-moddable engine classes (DayZServer 1.30)

**Дата калибровки:** 2026-12-26 · **Движок:** DayZServer 1.30.164484.93 (Linux) ·
**Скрипт:** [`tools/e2e/discover_non_moddable.py`](../../tools/e2e/discover_non_moddable.py) ·
**Список:** [`src/non_moddable.rs`](../../src/non_moddable.rs) (274 имени)

## Задача

Компилятор Enforce отвергает `modded class X` для движковых классов:
`Engine class 'X' cannot be modded.` Цель — эмпирически собрать полный список
таких классов для vanilla-модулей `3_Game`, `4_World`, `5_Mission` (DayZ 1.30) и
встроить его в LSP, чтобы ошибка была видна сразу при разборе, а не после запуска
сервера.

## Методика

- Из vanilla-скриптов извлекаются все `class`-объявления в `3_Game`/`4_World`/
  `5_Mission` (комментарии/строки маскируются); из рабочих модов (Expansion, CF,
  COT, dayz-devaliada, dayz-devaliada-exp, botorama) собираются все `modded class`
  и вычитаются как заведомо moddable (442 имени).
- **Selftest** на известных данных: батч moddable-классов → PASS; батч с
  `WeatherPhenomenon` → FAIL; индивидуально `WeatherPhenomenon` → FAIL с точным
  `Engine class 'WeatherPhenomenon' cannot be modded.`; индивидуально moddable → OK.
- **Эвристический срез:** классы с `proto`/`proto native` или private ctor/dtor
  (199 объявлений / 198 уникальных → 197 после вычитания known-moddable): 20 батчей
  по 10, упавших батчей → индивидуальные прогоны: 185 non-moddable, 11 moddable,
  1 other (`CargoList` — только `#ifdef PLATFORM_CONSOLE`/`SERVER_FOR_CONSOLE`).
- **Полный адаптивный прогон** оставшихся 5972 классов: 6 воркеров `DayZServer`,
  статический PBO-мод `nonmodbatch` (пересборка PBO без AddonBuilder), батч по 10;
  при падении батча все 10 классов идут в приоритетные индивидуальные запуски;
  скользящее окно 30 классов: `bad_rate ≥ 0.5` → `batch10 → individual`,
  `bad_rate ≤ 0.15` (≥20 наблюдений) → `individual → batch10`.
  - 586 батчей (503 OK, 83 FAIL), 947 индивидуальных запусков; 6 переключений
    режима; длительность ~45 мин на 6 воркерах.
  - Результаты: 5743 moddable, 89 non-moddable, 140 other.

## Итог

- **Подтверждено non-moddable: 274** (`3_Game` — 222, `4_World` — 52, `5_Mission` —
  0): 185 из эвристики + 89 из полного прохода. Список отсортирован в
  `src/non_moddable.rs`; все исходные 7 имён (`Object`, `Entity`, `EntityAI`, `Man`,
  `Human`, `DayZPlayer`, `InventoryItem`) входят в него.
- Moddable: 5754; other_error: 141 (вне скоупа списка):
  - 129 — `Unknown type 'X'` (классы в неактивных server-`#ifdef` ветках:
    dev/client/console);
  - 10 — шаблонные классы (`Blend2D`, `FSMBase`, `FSMTransition`, `HFSMBase`,
    `JsonFileLoader`, `OFSMBase`, `SimpleCircularBuffer`, `SimpleMovingAverage`,
    `multiMap`, `PlayerStat`): синтаксис `modded class X<Class T>` отвергнут
    компилятором (`Wrong number of template parameters`) — их moddability не
    подтверждена;
  - 1 — `Liquid`: `modded class Liquid {}` вызывает ошибку компилятора
    `Method 'GetLiquidConfigProperty' is private` + каскад `Bad type` (не
    `Engine class`).

## Встраивание в LSP

- `src/non_moddable.rs`: `NON_MODDABLE_ENGINE_CLASSES` (274) + бинарный helper
  `is_non_moddable_engine_class(name)`.
- `src/parser.rs`: `Parser::parse_class` после имени класса при `modded` + non-modable
  добавляет **recoverable critical parse error**
  `Engine class '<Name>' cannot be modded at line <N>` в `self.errors`; парсинг не
  прерывается, AST и последующие объявления сохраняются.
- LSP публикует `parser.get_errors()` как `DiagnosticSeverity::ERROR` (в `Ok` и `Err`
  ветках разбора), поэтому ошибка видна в `diagnostics`/`lsp_query diagnostics` как
  критическая; `nonModdableClasses` из настроек передаётся в парсер и расширяет
  список. Это **не lint** (`src/lint.rs` не задействован).
- `modded_class_diagnostics` больше не дублирует engine-ошибку; там остаётся только
  проверка module mismatch (для non-modable классов пропускается).

## Перегенерация при обновлении DayZ

```bash
python3 tools/e2e/discover_non_moddable.py --selftest
python3 tools/e2e/discover_non_moddable.py --heuristic --workers 6 --batch-size 10 --out /tmp/opencode/nonmoddable-sweep/heuristic
python3 tools/e2e/discover_non_moddable.py --adaptive --skip-heuristic --workers 6 --batch-size 10 --out /tmp/opencode/nonmoddable-sweep/adaptive
```

Артефакты текущей калибровки: `/tmp/opencode/nonmoddable-sweep/{heuristic1,adaptive-full1}/`.
