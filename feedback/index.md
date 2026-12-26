# Разбор фидбэка по LSP (декабрь 2026)

Фидбэк собран на опыте работы над модом `dayz-devaliada` (`OneShotDevaliada`).
Здесь — сводка по каждому файлу фидбэка, подтверждённые причины, что исправлено
и что остаётся.

**Актуальность списка:** в каталоге `feedback/` **36 файлов фидбэка**. Изначально было
учтено 10; добавились 4 файла от `2026-12-19` (`ifdef-branches-and-defines-not-checked`,
`object-issetfordeletion-not-caught`, `tolower-int-return-not-caught`,
`widget-hide-undefined-not-caught`), затем ещё 2 файла от `2026-12-19`
(`vector-mul-scalar-false-positive`, `duplicate-class-across-modules-and-parallel-queries`),
затем `method-on-string-literal-not-caught`; затем ещё 3 файла по итогам задачи Target
damage/AllowedWeapon (`implementation-omits-current-file`,
`multimod-nested-config-not-indexed`, `modded-class-module-mismatch-not-caught`), затем
`unnecessary-upcast-cast-not-flagged` (2026-12-20, расхождение diagnostics с предупреждением
компилятора `No need to use 'Cast' for up-casting`), затем `hover-function-param-empty`
(2026-12-20, hover по параметру функции пуст — оказалось неверной колонкой, закрыто), затем
`references-field-misses-modded-class-consumer` (2026-12-20, `references` по полю теряет
использования через типизированный параметр при `modded class` в другом моде), затем
`nested-dependency-defines-not-collected` (2026-12-20, defines из вложенных `*/Scripts/config.cpp`
в dependency root не собираются — `#ifdef`-ветка молча не проверяется), затем
`classto-out-param-type-false-positive` (2026-12-20, ложный ERROR на `Class.CastTo` с
`out Class`), затем `array-remove-swap-order-not-flagged` (2026-12-21, `array.Remove(0)` —
swap-remove теряет порядок; добавлен lint), затем `percent-float-assignment-not-flagged`
(2026-12-22, `%` в float-контексте — движковый `Unknown operator '%'`, диагностируется
калибровкой), затем `operator-type-matrix-calibration` (2026-12-22, калибровка операторов
Enforce: матрица `оператор × типы × контекст` на изолированном сервере), затем 3 файла
по итогам проверки скилла `lsp-investigation` (2026-12-23: позиции
`symbols`/`document-symbols` указывают на тип/ключевое слово вместо имени;
`references` пропускает `super.Method(...)` в `modded class`; предложение по
`--enclosing`/call hierarchy и batch/JSON-режиму CLI), затем ещё 2 ложных срабатывания, найденных на `dayz-devaliada` (`super.Method` в `modded class` с конструктором; потеря `class_parents` при reindex modded-файла), затем фидбэк по навигации в неактивной `#ifdef`-ветке и `references` для `Class.Cast` (2026-12-23), затем фидбэк по `workspace/symbol` и CLI `symbols`: scope/class-фильтры, project-first ранжирование и пояснение семантики глобального поиска (`2026-12-23-workspace-symbols-scope-and-ranking.md`), затем фидбэк по переносу строки перед `||` после `return` (`2026-12-24-multiline-logical-or-after-return-not-flagged.md`: LSP 0 errors, компилятор Enforce — `Unknown type '||'` и краш World-модуля).
Все 36 файлов учтены в таблице ниже.

> **Не баги инструмента (учтено в скиллах/доках):** `diagnostics` и `rename` строго по
> активному профилю; навигация (`hover`/`goto`/`references`/`completion`/`document-symbols`) с
> 2026-12-23 сама использует альтернативный профиль AST, если позиция в неактивной `#ifdef`-ветке; `implementation` от обычного override — реализации ниже по иерархии (все хуки искать
> от базового объявления; у `modded class` override текущий файл теперь включается); `references`
> на типе в сигнатуре (`string`/`PlayerBase`) возвращает использования типа (проверять `hover`
> перед `references`); `symbols <Name>` — глобальный `workspace/symbol` (проект + зависимости),
> поэтому одноимённые методы неродственных классов в выдаче ожидаемы — для member lookup
> использовать `document-symbols`/`references`/`hover`/`goto` с `resolved:`. Подробные правила
> добавлены в `botorama/.opencode/skills/lsp-{dev,research,review,investigation}/SKILL.md` и docs.

## Файлы фидбэка

- [2026-12-16-hover-calllater-callback-arg.md](2026-12-16-hover-calllater-callback-arg.md)
- [2026-12-16-hover-native-methods-no-info.md](2026-12-16-hover-native-methods-no-info.md)
- [2026-12-16-layout-not-validated.md](2026-12-16-layout-not-validated.md)
- [2026-12-16-multiple-declaration-not-caught.md](2026-12-16-multiple-declaration-not-caught.md)
- [2026-12-16-native-method-signatures-missing.md](2026-12-16-native-method-signatures-missing.md)
- [2026-12-16-undefined-field-not-caught.md](2026-12-16-undefined-field-not-caught.md)
- [2026-12-16-undefined-method-not-caught.md](2026-12-16-undefined-method-not-caught.md)
- [2026-12-18-formula-too-complex-not-caught.md](2026-12-18-formula-too-complex-not-caught.md)
- [2026-12-18-hover-widget-member-chain-empty.md](2026-12-18-hover-widget-member-chain-empty.md)
- [2026-12-18-module-files-not-indexed.md](2026-12-18-module-files-not-indexed.md)
- [2026-12-19-ifdef-branches-and-defines-not-checked.md](2026-12-19-ifdef-branches-and-defines-not-checked.md)
- [2026-12-19-object-issetfordeletion-not-caught.md](2026-12-19-object-issetfordeletion-not-caught.md)
- [2026-12-19-tolower-int-return-not-caught.md](2026-12-19-tolower-int-return-not-caught.md)
- [2026-12-19-widget-hide-undefined-not-caught.md](2026-12-19-widget-hide-undefined-not-caught.md)
- [2026-12-19-vector-mul-scalar-false-positive.md](2026-12-19-vector-mul-scalar-false-positive.md)
- [2026-12-19-duplicate-class-across-modules-and-parallel-queries.md](2026-12-19-duplicate-class-across-modules-and-parallel-queries.md)
- [2026-12-19-method-on-string-literal-not-caught.md](2026-12-19-method-on-string-literal-not-caught.md)
- [2026-12-19-implementation-omits-current-file.md](2026-12-19-implementation-omits-current-file.md)
- [2026-12-19-multimod-nested-config-not-indexed.md](2026-12-19-multimod-nested-config-not-indexed.md)
- [2026-12-19-modded-class-module-mismatch-not-caught.md](2026-12-19-modded-class-module-mismatch-not-caught.md)
- [2026-12-20-unnecessary-upcast-cast-not-flagged.md](2026-12-20-unnecessary-upcast-cast-not-flagged.md)
- [2026-12-20-hover-function-param-empty.md](2026-12-20-hover-function-param-empty.md)
- [2026-12-20-references-field-misses-modded-class-consumer.md](2026-12-20-references-field-misses-modded-class-consumer.md)
- [2026-12-20-nested-dependency-defines-not-collected.md](2026-12-20-nested-dependency-defines-not-collected.md)
- [2026-12-20-classto-out-param-type-false-positive.md](2026-12-20-classto-out-param-type-false-positive.md)
- [2026-12-21-array-remove-swap-order-not-flagged.md](2026-12-21-array-remove-swap-order-not-flagged.md)
- [2026-12-22-percent-float-assignment-not-flagged.md](2026-12-22-percent-float-assignment-not-flagged.md)
- [2026-12-22-operator-type-matrix-calibration.md](2026-12-22-operator-type-matrix-calibration.md)
- [2026-12-23-symbol-positions-not-identifier-name.md](2026-12-23-symbol-positions-not-identifier-name.md)
- [2026-12-23-references-misses-super-method-calls.md](2026-12-23-references-misses-super-method-calls.md)
- [2026-12-23-cli-enclosing-context-and-batch.md](2026-12-23-cli-enclosing-context-and-batch.md)
- [2026-12-23-super-in-modded-class-with-constructor.md](2026-12-23-super-in-modded-class-with-constructor.md)
- [2026-12-23-modded-class-parent-lost-on-reindex.md](2026-12-23-modded-class-parent-lost-on-reindex.md)
- [2026-12-23-navigation-inactive-ifdef-profile-and-class-cast-references.md](2026-12-23-navigation-inactive-ifdef-profile-and-class-cast-references.md)
- [2026-12-23-workspace-symbols-scope-and-ranking.md](2026-12-23-workspace-symbols-scope-and-ranking.md)
- [2026-12-24-multiline-logical-or-after-return-not-flagged.md](2026-12-24-multiline-logical-or-after-return-not-flagged.md)

---

## Главный вывод

1. **Часть первого фидбэка — ошибка конфигурации запроса.** `lsp_query.py` открывал root
   `botorama` вместо `dayz-devaliada`: не находился `config.cpp` мода (`files[]`/`defines[]`),
   индекс не содержал файлы мода, `#ifdef OSD_QUEST_DEBUG`-блоки вырезались. Исправлено
   автоопределением root и чтением `.vscode/settings.json`.
2. **Остальное — реальные пробелы сервера**, исправленные в двух проходах: проверка членов
   типов, резолв цепочек вызовов, сигнатуры в hover, точные позиции дублей, type-checking
   присваиваний/аргументов/возвратов.
3. **Профили defines (`client`/`server`) и `#ifdef`:** LSP учитывает `defines[]` из
   `config.cpp` (включая dependency-моды) и preload `#define` (`*_Defines.c`/`*Preload*`).
   Диагностика открытого документа идёт по активному профилю, индекс строится lenient-образом
   по клиентскому и серверному профилям (обе ветки `#ifdef SERVER` доступны для навигации).
   Профиль переключается в живой сессии (`enforceScriptLsp.setDefinesProfile`) и через
   `lsp_query.py --profile client|server`.
4. **Type-checking консервативный:** ловятся несовместимые primitive/known-class типы в
   инициализаторах, присваиваниях, аргументах и `return`; неизвестные/динамические/шаблонные
   типы и перегрузки пропускаются (чтобы не было ложных срабатываний).
5. **Калибровка `Formula too complex` проведена** на изолированном экземпляре DayZServer
   (порт 2033); результаты и оставшиеся ограничения — ниже.

---

## Сводка по фидбэку (актуально на 2026-12-23)

| Фидбэк | Статус | Причина / подтверждение | Что сделано / осталось |
|---|---|---|---|
| [module-files-not-indexed](2026-12-18-module-files-not-indexed.md) | ✅ Исправлено | `lsp_query.py` открывал root `botorama`; конфиг мода не находился. С правильным root — 0 warnings. | Автоопределение root; чтение `.vscode/settings.json`; `workspaceFolders` fallback; живое обновление при изменении `config.cpp` (в т.ч. несохранённого текста в редакторе). |
| [formula-too-complex-not-caught](2026-12-18-formula-too-complex-not-caught.md) | ✅ Исправлено + откалибровано | Строка была в `#ifdef OSD_QUEST_DEBUG`; root/define не активны. Правило уже было. | Пороги `lintMaxConcat`/`lintMaxLogical` настраиваются (`initializationOptions`/settings/CLI). Defaults `15`/`8` проверены на реальном компиляторе (таблица ниже): `+` в аргументе падает с 16 операторов, в присваивании — с 18; `&&` с 16; `\|\|` с 18. `15` ловит все `+`-фейлы. |
| [hover-widget-member-chain-empty](2026-12-18-hover-widget-member-chain-empty.md) | ✅ Исправлено | Строки были неактивны по `#ifdef OSD_QUEST_DEBUG`; hover падал в поиск по голому имени. | Root/defines исправлены; member-access в активной ветке резолвится. В `get_hover` добавлена защита: если по тексту это `obj.member`, а AST-узла нет (неактивный `#ifdef`), не подставляется одноимённый глобальный символ. Повторная проверка 2026-12-20 (жалоба ревьюера на `TextWidget.GetTextSize` goto/hover): на текущем бинарнике не воспроизводится — hover даёт `GetTextSize(out int sx, out int sy): Primitive("void")`, goto → `1_core/proto/enwidgets.c:210:8`. |
| [multiple-declaration-not-caught](2026-12-16-multiple-declaration-not-caught.md) | ✅ Исправлено | `foreach`-символы имели `Span(0,0)`; диагностика дубля указывала на первое объявление; lint дублировал ошибку. | Span-ы `foreach`; сообщение `previous declaration at line X, duplicate at line Y` (диагностика на втором объявлении); дубль-проверка убрана из lint. Для серверной ветки — `--profile server`. |
| [hover-calllater-callback-arg](2026-12-16-hover-calllater-callback-arg.md) | ⚠️ Требует профиля `server` | `Init` и вызов — в `#ifdef SERVER`; при активном SERVER hover по `Init` работает (bare-identifier по классу). | Спец-код для `CallLater` не нужен. Проверять с `--profile server` (или `--define SERVER`). |
| [hover-native-methods-no-info](2026-12-16-hover-native-methods-no-info.md), [native-method-signatures-missing](2026-12-16-native-method-signatures-missing.md) | ✅ Исправлено | Ломалась цепочка `GetGame().GetPlayers(...)`: не резолвился return type глобальной функции; `Symbol` не хранил параметры. `enscript.c` не парсился из-за `proto external static`. | `resolve_callable_return_type` (функции/методы, цепочки `GetGame().GetCallQueue(...).CallLater(...)`); `Symbol.signature`/`parameters` + `format_parameters`/`type_ref_display`; hover показывает сигнатуру с `out`/дефолтами. Soft-модификаторы парсера исправлены — `enscript.c` 0 parse-ошибок. |
| [undefined-field-not-caught](2026-12-16-undefined-field-not-caught.md), [undefined-method-not-caught](2026-12-16-undefined-method-not-caught.md) | ✅ Исправлено | Semantic проверял только `Class.GlobalFunc()`; `obj.Missing`/`array.Contains` не ловились. | Type-aware member validation: `GlobalEnvironment` хранит типы членов/возвратов/параметры; учитываются наследование, `modded class`, enum variants, static, неявный корень `Class` (`Cast/CastTo/ToString`), `Target.Cast(x)`. Неизвестные/динамические/неполные типы пропускаются. `array.Contains` → ERROR, `array.Find` — чисто. |
| [layout-not-validated](2026-12-16-layout-not-validated.md) | ✅ Исправлено | Сервер знал только `.c`/Enforce; `.layout` не ассоциировался. | `src/layout.rs`: парсер/валидатор `.layout` (скобки/кавычки, один root, `*WidgetClass`, атрибуты/флаги/цвета/enum, негативный size, multi-word attr без кавычек, дубли имён, `Margin`/`Padding`, `"exact text size"`, `style` по `.styles`). `lsp.rs` роутит `.layout`; extension ассоциирует `.layout` и следит за `*.styles`; `Workspace.style_names`; `lsp_query.py` работает с layout. |
| `Incompatible parameter`, `Bad type` (из [formula-too-complex](2026-12-18-formula-too-complex-not-caught.md)) | ✅ В основном: type-checking добавлен | `Incompatible parameter 'classKey'/'traderKey'` — несовместимый аргумент/присваивание `int`→`string`. `Bad type 'OSD_JsonConfig'` отдельно не воспроизведён (возможен каскад); generic static access теперь не даёт ложных. | Проверки initializer/assignment/`return`/call-args; `void`-параметры нативов трактуются как wildcard (`Serializer.Read(void)`), `Cast`-цепочка возвращает целевой тип. Перегрузки/неизвестные/шаблонные типы пропускаются. |
| [ifdef-branches-and-defines-not-checked](2026-12-19-ifdef-branches-and-defines-not-checked.md) | ✅ Основное исправлено | Нужны defines проекта, preload-defined и проверка активных веток. | `config.cpp` под `dependencyRoots` + preload `#define` (`*_Defines.c`/`*Preload*`) собираются в `Workspace::defines_for`; `#define`/`#undef` в лексере; профили client/server (`serverDefines` по умолчанию `["SERVER"]`), можно добавлять `--server-define(s)`/settings; диагностика активного профиля; lenient-индекс по обоим профилям; live-переключение `enforceScriptLsp.setDefinesProfile`; `lsp_query --profile`. `script_*.log` автоматически не парсится (defines берутся из config/preload/профиля). |
| [object-issetfordeletion-not-caught](2026-12-19-object-issetfordeletion-not-caught.md) | ✅ Исправлено | `Object` не имеет `IsSetForDeletion` (метод у `EntityAI`). | `obj.IsSetForDeletion()` на `Object` → `Undefined member 'IsSetForDeletion' on type 'Object'` + генерическая подсказка `(exists on derived class 'EntityAI'; cast first, e.g. EntityAI.Cast(...))`; `EntityAI.Cast(obj)` корректно даёт `EntityAI`. Проверено unit + изолированным E2E. |
| [tolower-int-return-not-caught](2026-12-19-tolower-int-return-not-caught.md) | ✅ Исправлено | `proto int ToLower()` возвращает `int`. | Hover показывает `ToLower(): int`; `string x = s.ToLower()` и `F(s.ToLower())` (параметр `string`) дают ERROR (`Incompatible type`/`Incompatible parameter`). Конкатенация `"a" + s.ToLower()` теперь даёт WARNING линтера (`ToLower() mutates the string in place and returns int...`); исправленный код с `s.ToLower();` отдельной строкой — 0 warnings. |
| [widget-hide-undefined-not-caught](2026-12-19-widget-hide-undefined-not-caught.md) | ✅ Исправлено | `Widget`/`ButtonWidget` не имеют `Hide()`; есть `Show(bool)`. | `button.Hide()` → `Undefined member 'Hide' on type 'ButtonWidget'`, `button.Show(false)` — без ошибки. Подсказку `Show(false)` не добавляем (недоработка документации, молчаливой ошибки нет). Клиентская ветка активна в профиле `client` (по умолчанию). |
| [vector-mul-scalar-false-positive](2026-12-19-vector-mul-scalar-false-positive.md) | ✅ Исправлено | Ложный ERROR: `pos + dir * 1.5` → `cannot assign 'float' to 'vector'`. `expr_type_ref` возвращал `float` при любом `float`-операнде, даже если второй — `vector`. | `src/semantic.rs`: `vector` в `+`/`-`/`*`/`/` даёт `vector`; числовой результат — только если оба операнда numeric; иначе консервативный `None`. Unit-тест `test_vector_scalar_arithmetic_is_not_flagged`; E2E-фикстура `pos = pos + dir * 1.5` → 0 errors в client/server. |
| [duplicate-class-across-modules-and-parallel-queries](2026-12-19-duplicate-class-across-modules-and-parallel-queries.md) | ✅ Исправлено (включая повтор 2026-12-20) | В монорепо два мода с `class OSD_QuestInstance` (разные `m_Objectives`). `SymbolIndex` сливал члены одноимённых классов; из-за `HashSet<PathBuf>`/HashMap обхода порядок был случайным → иногда побеждал соседний мод (`array<OSD_Objective_Config>` вместо `array<OSD_ObjectiveData>`). | `Workspace::module_key_for` (ближайший `config.cpp`), `SymbolIndex::environment_for_uri`: при конфликте plain-классов выбирается объявление из модуля текущего файла (fallback — детерминированно по URI), члены чужих plain-дублей отфильтрованы, `modded class` добавляются; сортировка `compiled_dirs`/`read_dir`/occurences. Unit-тест `duplicate_class_prefers_same_module`; real `dayz-devaliada`: 3 последовательных + 4 параллельных запроса `OSD_QuestModule.c` → 0 errors. **Повтор 2026-12-20:** исправлено: `Workspace` парсит `requiredAddons[]` и строит `module_dependencies`; `SymbolIndex` выбирает дубль по цепочке `same module → requiredAddons dependency → URI`; `tR_Custom/DM_OSD_QuestModule_Server.c` (server) → 0 errors/0 warnings; unit-тест `duplicate_class_prefers_required_addon_module`. |
| [method-on-string-literal-not-caught](2026-12-19-method-on-string-literal-not-caught.md) | ✅ Исправлено | `typename t = "ItemBase".ToType();` — LSP 0 errors (client/server), сервер: `Undefined function 'ItemBase.ToType'`, падение компиляции World-модуля. Вызов метода на строковом литерале (литерал воспринимается как имя типа). | `src/semantic.rs`: `Expression::Call` с `MemberAccess` на `StringLiteral` → `ERROR: Cannot call method 'ToType' on string literal "ItemBase" (undefined function 'ItemBase.ToType'; assign the string to a variable first)`. Вызов на строковой переменной не флагуется; unit-тест `test_method_call_on_string_literal_is_reported`. |
| [implementation-omits-current-file](2026-12-19-implementation-omits-current-file.md) | ✅ Исправлено | `implementation` на `modded class X` override исключал декларацию под курсором (общий `exclude` для базовых declaration) → из своего файла self отсутствовал, а из ванильного — присутствовал. | `src/lsp.rs`: для `modded class` декларация больше не исключается (остальные override'ы как прежде); unit-тест `test_implementation_on_modded_class_override_includes_self`; E2E `OSD_KillHook.c:97` → 5 локаций, включая `OSD_KillHook.c:97`. |
| [multimod-nested-config-not-indexed](2026-12-19-multimod-nested-config-not-indexed.md) | ✅ Основное исправлено | `Workspace` строил `compiled_dirs` как `prefix_map[prefix] + "/" + sub`, что ломало вложенные `config.cpp` (`src/mods/tR_Custom/config.cpp` + `files[]="tR_Custom/tR_Devaliada/4_World"`). | `src/workspace.rs`: резолв `files[]` сначала как существующего каталога относительно `config_dir.parent()` → `config_dir` → `root`, fallback на legacy prefix-map; unit-тест `test_workspace_nested_mod_config_resolves_relative_to_parent`; E2E `OSD_ObjectiveDispatch_BanditCamp.c` (server) → 0 errors/0 warnings. `references` теперь учитывает `includeDeclaration` (E2E `OnPlayerDied` → 3 locations с декларацией). Остались мелочи из файла: `lsp_query <cmd> --help` не печатает глобальные флаги (обход: `lsp_query.py --help` / флаги до подкоманды), у `symbols` нет фильтра `--scope` (обход: более точный запрос + `--limit`). |
| [modded-class-module-mismatch-not-caught](2026-12-19-modded-class-module-mismatch-not-caught.md) | ✅ Исправлено | `modded class EntityAI` в `4_World`: LSP не проверял (1) движковые классы нельзя modded, (2) `modded` должен быть в том же script-модуле, что оригинал; компилятор → `Unknown type 'EntityAI'`. | `src/non_moddable.rs`: калиброванный список 274 non-moddable классов DayZ 1.30 (185 эвристика + 89 полный адаптивный прогон; `tools/e2e/discover_non_moddable.py`); `Parser::parse_class` → recoverable ERROR `Engine class 'X' cannot be modded at line N` (не lint), + `nonModdableClasses`; ERROR `modded class 'X' is declared in module 'Game' (3_Game), but file belongs to 'World' (4_World)` (модуль по пути `1_Core`/`2_GameLib`/`3_Game`/`4_World`/`5_Mission`). Опции в extension/lsp_query; unit-тесты; скан 368 project + 768 dependency modded-файлов — 0 ложных срабатываний; фикстура → обе ошибки. |
| [unnecessary-upcast-cast-not-flagged](2026-12-20-unnecessary-upcast-cast-not-flagged.md) | ✅ Исправлено | `diagnostics` давал 0/0, а компилятор — `SCRIPT (W): ... No need to use 'Cast' for up-casting` для `ItemBase.Cast(stash)` (`stash` уже `UndergroundStash extends ItemBase`). | `src/semantic.rs`: WARNING `No need to use 'Cast' for up-casting: expression already has type 'X' (subclass/same as 'Y')` для `Target.Cast(expr)` с известным статическим типом-наследником/равным; down-cast/неизвестные типы молчат. Unit-тест `test_unnecessary_upcast_cast_warning`; E2E server: `OSD_QuestModule.c:3073`, `tR_Custom/ActionUnrestrainSelf.c:9`, `StyleInspector.c:78`, `MissionBaseWorld.c:110`, `MissionServer.c:198/204` — предупреждения совпадают с логом компилятора. |
| [hover-function-param-empty](2026-12-20-hover-function-param-empty.md) | ✅ Закрыто (не баг) | В запросе `OSD_QuestModule.c 5011 21` колонка 21 (1-based, табы=1 символ) попадает на пробел после `=` перед `(`; hover-лог: `result:"miss","branch":"symbol","reason":"position_out_of_bounds_or_not_identifier"`, `line_text` — строка `bool wasStarted = (oldStartedByQuest ...`. До идентификатора 2 символа. | Hover на корректной колонке работает: `5011 23` и объявление `4984 50` → `(parameter) oldStartedByQuest: Template("map", [Primitive("string"), Primitive("int")])`. Нужен не код-фикс, а правильная колонка (1-based); новые hover-логи с `reason`/`line_text` позволили подтвердить за секунду. |
| [references-field-misses-modded-class-consumer](2026-12-20-references-field-misses-modded-class-consumer.md) | ✅ Исправлено | Причины: (1) `local_types` был один на файл — поздний `bool cond` в другом методе перезаписывал `cond: OSD_ObjectiveToComplete` в `Check`; (2) `object_name` не заполнялся для цепочек `objective.ToComplete.Quantity`. | `src/index.rs`: `local_types` с ключом `"{method_line}:{name}"`, `resolve_object_type` читает method-scoped ключ и рекурсивно идёт по dotted-цепочке `member_chain_name` → `find_field_type`; `foreach`-переменные добавляются в `local_types`; `src/lsp.rs`: `local_types_from_doc` фильтрует символы по span метода; cache format v4 (актуальный — v5). Unit-тесты `local_types_are_scoped_per_method_for_member_references`, `chained_member_access_resolves_field_owner`. E2E: `OffRadius` → `OSD_ObjectiveDispatch.c:48,49`; `Quantity` → `OSD_ObjectiveDispatch.c:44` + `OSD_QuestModule.c:2200`; `Count` → `OSD_ObjectiveDispatch.c:37,44`; hover/goto без изменений. |
| [classto-out-param-type-false-positive](2026-12-20-classto-out-param-type-false-positive.md) | ✅ Исправлено | `Class.CastTo(eAIBase ai, Object obj)` (`DM_BanditCampManager.c:582`, server) → ложный ERROR `Incompatible parameter 'to' (expected 'Class', got 'eAIBase')`. Причина — регрессия из `d02d325`: для `out` проверялась обратная совместимость (`var` принимает `param`), из-за чего `out Class to` с наследником `eAIBase` отклонялся. | `src/semantic.rs`: для `out`/`inout` восстановлено обычное направление `types_compatible(param, actual)` (как у обычных аргументов): `out Class` принимает любой наследник `Class`, `Class.CastTo(var, obj)` валиден; несовместимые `out int`/`out Player` по-прежнему ловятся. Unit-тест `test_class_castto_out_param_accepts_subtype_and_invalid_out_rejected`; проверено на `DM_BanditCampManager.c:582` (server) — 0 errors. |
| [nested-dependency-defines-not-collected](2026-12-20-nested-dependency-defines-not-collected.md) | ✅ Исправлено | Причина: dependency `config.cpp` (`DayZExpansion/Hardline/Scripts/config.cpp`) парсился, но его `defines[]` применялись только по nearest-config от файла; `defines_for` не включал defines dependency-модулей глобально. | `src/workspace.rs`: `Workspace.dependency_defines` (union `defines[]` всех dependency-root конфигов) добавляется в `defines_for` для всех файлов, сохраняется в `derive_with_default_defines`; unit-тест `test_nested_dependency_config_defines_are_collected`. E2E: `tR_Custom/DM_OSD_QuestModule_Server.c --profile server` без `--define` теперь совпадает с прогоном с `--define EXPANSIONMODHARDLINE` (Hardline-ветка активна; 0 errors/0 warnings после также исправления дублей). |
| [array-remove-swap-order-not-flagged](2026-12-21-array-remove-swap-order-not-flagged.md) | ✅ Исправлено | `array.Remove(index)` в Enforce — swap-remove (последний элемент встаёт на место удалённого): `m_ToastQueue.Remove(0)` в FIFO-очереди перемешивал тосты, LSP молчал. | `src/lint.rs`: warning `array-swap-remove-order` (id правила в `Diagnostic.code`): `recv.Remove(0)` → подсказка `RemoveOrdered(0)`; `recv.Remove(i)` внутри `foreach` по тому же массиву или `for` с `recv.Count()`/`recv.Size()` в условии → «while iterating» (без дубля head); `RemoveOrdered` не флагуется; inline-подавление `// lint:allow array-swap-remove-order` (строка комментария/следующая; список правил с точным id; для блочного комментария — закрывающая строка). +22 unit-теста (301 passed, 0 failed). E2E на pre-fix `HEAD~1`: `OSD_QuestToastTracker.c:70`, `OSD_QuestModule.c` client 6202/6212/6222 + server 2056, `ColdZeroHitBridge.c:43` (client, файл под `#ifndef SERVER`) → warning с `code="array-swap-remove-order"`; текущий HEAD (с `RemoveOrdered`) — 0 warnings. Ограничения: `for` — только `Count()`/`Size()` в условии (кэш `n = arr.Count()` не ловится); `while` не отслеживается (кроме `Remove(0)`); receivers только identifier/member-chain (`GetQueue()`, `super.arr` пропускаются). |
| [percent-float-assignment-not-flagged](2026-12-22-percent-float-assignment-not-flagged.md) | ✅ Исправлено | `float phase; phase = botId % 60;` — `%` в float-контексте; LSP давал 0 warnings, компилятор DayZ — `Unknown operator '%'` (краш сервера). | `src/semantic.rs`: `%` валиден только для `int`/`bool`-операндов; float-операнд → `Unknown operator '%'` (+ `Math.ModFloat`), float-контекст (инициализатор/присваивание/`return`/аргумент) → `Unknown operator '%': engine compiler rejects '%' in float context` (+ `Math.ModFloat`), `%` в `vector`-контексте OK (`Z`), `%=` — parse error. Смежные правила W2–W5 (`vector[i]`, ICE compound, унарные, матрица контекстов) и фикс `vector arr[N]` в `parser.rs`. Unit-тесты: 360 passed, 0 failed, 1 ignored. E2E: pre-fix `HearthsideIndoorHeating.c:396` (server) → ERROR с подсказкой; old-vs-new по 383 `.c` `dayz-devaliada`: 0 новых diagnostics (client 63→63, server 65→65). Бинарник `/opt/enf-lsp/enforce-script-lsp` sha256 `183f6d27…`. |
| [operator-type-matrix-calibration](2026-12-22-operator-type-matrix-calibration.md) | ✅ Калибровка + W1–W6 внедрены | Не баг, а исследование: 2262 кейса + W5 mini-calibration 780 кейсов (KNOWN-GOOD контексты, `=`/init, `v[0]`); 4 изолированных воркера, валидация одиночными прогонами (244 + 188, 0 расхождений по kind/тексту; 2 UB `~`-значения). | Полные таблицы: `docs/research/operator-matrix-2026-12-22/{README,summary,w5-contexts-summary,validation_summary,w5-contexts-validation}.md`; `docs/research/operator-usage.md`. В LSP внесены W1–W6 (см. `src/semantic.rs`/`parser.rs`, README/AGENTS): `%`-float, `vector[i]`, ICE compound, унарные, выравнивание type-checker по матрицам, `vector arr[N]`; E2E 0 новых diagnostics; деплой sha256 `183f6d27…`. |
| [symbol-positions-not-identifier-name](2026-12-23-symbol-positions-not-identifier-name.md) | ✅ Исправлено | `symbols`/`document-symbols` печатали начало объявления (return type/`static`/тип поля), а не имя; `hover 4400:2` → `(class) bool`, `references` на типе возвращал usages типа. Причина: `selection_range`/`location.range` строились из полного span, хотя парсер/индекс хранят `name_span` (`symbol_name_spans`). | `src/lsp.rs`: `document_symbols_from_program`/`class_to_document_symbol` — `selection_range` = `name_span`, `range` = полный span; `workspace_symbols` — `name_span_for_symbol` (fallback `sym.span` для dependency-корней). `tools/lsp_query.py`: hint при позиции в сигнатуре объявления + `--follow-declaration`, `resolved:` для references. +3 unit-теста (363 passed). E2E: `symbols ProcessSpawnObjectivesForInstance` → `OSD_QuestModule.c:4421:7`, `symbols FindData` → `OSD_ObjectiveDispatch.c:6:27`; фикстура `Method SetHealth 20:7`. |
| [references-misses-super-method-calls](2026-12-23-references-misses-super-method-calls.md) | ✅ Исправлено | `references` не включал `super.Check(...)` в `modded class` (и в точке `super.Check` — «no references»), хотя hover резолвил: `resolve_object_type("super")` брал только `class_parents`, а у `modded class` без `extends` там `None`/родитель. | `src/index.rs`: `super` в `modded class X` (тот же URI) → origin `X` (при явном `extends Y` → `Y`), иначе `class_parents`; `src/lsp.rs`: `collect_identity_declaration_spans_with_modded` для references (rename — строгий module-фильтр). +4 unit-теста. E2E `dayz-devaliada`: references от base (30:14), override (10:23) и `super.Check` (13:17) → одинаковые 5 локаций, включая `:13:17` и `:10:23`. |
| [cli-enclosing-context-and-batch](2026-12-23-cli-enclosing-context-and-batch.md) | ✅ Исправлено | `lsp_query.py` для исследований: длинные `references` без контекста, round-trip на каждый запрос, нет агрегации/иерархии вызовов. | `tools/lsp_query.py`: `--enclosing` (`path:line:col [Class.Method]`, JSON-поле `enclosing`), `--json`, `--batch-jsonl` (одна LSP-сессия, `profile`/`enclosing`/`files`/`count`/`follow_declaration` per request, валидация полей), `--files`/`--count`, hint/`--follow-declaration`, `resolved:`; смерть сервера/EOF без таймаутов; ошибки: stderr + ненулевой exit code. **F5:** LSP call hierarchy (`prepareCallHierarchy`/`incomingCalls`/`outgoingCalls`, `callHierarchyProvider`; `index.rs` `usages_for_identity`/`declaration_for_identity`/`incoming_calls_for`/`outgoing_calls_for`) + CLI `incoming-calls`/`outgoing-calls` (aliases `incoming`/`outgoing`), JSON/batch raw result. Python unit-тесты `tools/test_lsp_query.py` (35 тестов); Rust 381 passed. После ревью: override-семейство агрегируется для call hierarchy (`incoming-calls` base `GetHealth` включает вызов через `TutorialDerived`), `super.View` в `outgoing` — базовое/plain объявление (не self-edge), `usage_names_by_method`/группировка caller-lookup'ов, `did_close` dependency-файла сохраняет usages при `indexDependencyUsages=true`. E2E: `incoming-calls SetHealth` → `Init`, `outgoing-calls Init` → 8 callee; `dayz-devaliada`: `incoming-calls Check` → 3 вызова (включая `super.Check`), `outgoing-calls Check` modded → `GetCounter`/`DM_GetBotsCount`/базовый `Check` (`OSD_ObjectiveDispatch.c:35`). Ограничения: call hierarchy — методы/функции; dependency-вызовы только при `indexDependencyUsages`; chained-вызовы (`GetGame().GetWorkspace().CreateWidgets(...)`, `Cast(...)`) без resolved receiver identity не входят. |
| [super-in-modded-class-with-constructor](2026-12-23-super-in-modded-class-with-constructor.md) | ✅ Исправлено | `modded class PlayerBase` с конструктором `void PlayerBase()`: `super.OnUnconsciousStop` ложно резолвился в `ManBase` → `Undefined member 'OnUnconsciousStop' on type 'ManBase'` (PlayerBase.c:84). Причина: `symbol_table.lookup(current)` в `semantic.rs` находил конструктор-метод вместо class-символа → `is_modded=false`. Не регресс F1–F5 (логика с `fc3508f`). | `src/semantic.rs`: `current_class_super_target_is_self` (save/restore в `analyze_class`, `is_modded && extends.is_none()`), обе ветки `Expression::Super` используют его (modded без extends → origin X; modded с extends/обычный → `parent_of`). +5 unit-тестов (386 passed). E2E: `OneShot/.../PlayerBase.c` → 0 errors client/server. Регресс old-vs-new (902 `.c` × 2 профиля, 4 репо): added 0; removed 4 уникальных ложных (`PlayerBase.c:84`, `Weapon_Base.c:206`, `CarScript.c:52`, `botorama/modded_PlayerBase.c:17`). |
| [modded-class-parent-lost-on-reindex](2026-12-23-modded-class-parent-lost-on-reindex.md) | ✅ Исправлено | При старте с открытым `OSD_QuestBotNpc.c` (pending-edit до сборки env) — 6 ложных ошибок (`expected 'EntityAI', got 'eAIBase'/'ExpansionNPCBase'/'ExpansionStaticObjectBase'` строки 26/65/101/111, `EEInit`/`EEDelete` 107/117): `remove_file` удалял `class_parents` для `modded class X`, reindex вставлял `None`. Не регресс F1–F5 (`9d50fce`+`b08d236`). | `src/index.rs`: in-memory `class_ops_by_name`/`template_params_by_name`/`type_aliases_by_name` + reverse-индексы по URI; `recompute_class_parent`/`recompute_template_params`/`recompute_type_alias` по правилам `apply_file_data` (modded без extends — `or_insert(None)`, plain/extends — перезапись, alias — `or_insert(Some)`); `remove_file`/`apply_file_data` пересчитывают (идемпотентно), `FORMAT_VERSION` не менялся. +6 unit-тестов (392 passed). E2E: startup-репро `OSD_QuestBotNpc.c` (didOpen до готовности индекса) → 0 diagnostics (old: 6 ложных на 26/65/101/107/111/117), обычный diagnostics 0/0; регресс old-vs-new — added 0. |
| [navigation-inactive-ifdef-profile-and-class-cast-references](2026-12-23-navigation-inactive-ifdef-profile-and-class-cast-references.md) | ✅ Исправлено | В `OSD_KillHook.c:25` (файл целиком `#ifdef SERVER`) при `activeProfile="client"` hover/goto/references по `killerEntity`/`ItemBase.Cast` пустые: документ парсился только с defines активного профиля (пустой `program`/`symbol_table`); плюс `references` на `ItemBase.Cast` пуст и в server-профиле — `find_declaring_class` не проверял неявный корень `Class`. | `src/lsp.rs`: `DocumentData.alternate` — второй профиль парсится/анализируется при `has_preprocessor_directives` и `mentions_any_define(active Δ alt)` (`build_alternate_document`/`analyzer_for_document`, диагностики alt отбрасываются); `coverage_rank`/`alternate_preferred`/`nav_doc_variants` выбирают по innermost-объявлению (метод/функция/поле > класс; alt первым в неактивной ветке, в т.ч. внутри общего класса; active — в общей/`#else`); `references`/`prepare_call_hierarchy` отбрасывают фиктивный `l:uri:0:name`; outline/folding/semantic-tokens/inlay-hints объединяют active+alt с дедупликацией; rename и diagnostics — строго активный профиль. `src/index.rs`: fallback `find_declaring_class` на неявный `Class` (явный родитель приоритетнее); `src/lsp.rs`: references включают объявление `m:Class:<member>` из dependency-корней (enscript.c). +13 unit-тестов (405 passed). E2E client: `OSD_KillHook.c` hover/goto/references `killerEntity` (7 refs) и `Cast` (goto enscript.c:94:15, 551 ref), diagnostics 0/0; смешанный файл (общий класс + `#ifdef SERVER`-метод) — references/hover/goto/outline работают; регресс old-vs-new (902 `.c` × 2 профиля): added 0, removed 0. |
| [workspace-symbols-scope-and-ranking](2026-12-23-workspace-symbols-scope-and-ranking.md) | ✅ Исправлено | `workspace/symbol` возвращает все одноимённые символы из проекта + dependency roots (по LSP-спецификации это корректно; `references` остаётся identity-scoped). Шум: `symbols Check` — 200 результатов (cap), 8 exact, проектное `OSD_ObjectiveDispatch.Check` на 5-м месте после dependency; `symbols OSD_ObjectiveDispatch.Check` пуст; `--scope`/`--class`/`--exact` нет. | Предложение: project-first ранжирование в `workspace_symbols` (`src/lsp.rs:2284`, до cap 200), CLI-фильтры `--scope root|deps|all`, `--class`, `--exact`, `--kind`, поддержка `Class.Method` (для class-qualified запроса — с базовым классом/`modded`-цепочкой, без unrelated-классов), origin/модуль в выводе. Обновлён скилл `lsp-investigation` (см. выше). **План:** [docs/plans/workspace-symbols-scope-and-class-hierarchy.md](../docs/plans/workspace-symbols-scope-and-class-hierarchy.md); **требования:** [docs/plans/workspace-symbols-scope-and-class-hierarchy-requirements.md](../docs/plans/workspace-symbols-scope-and-class-hierarchy-requirements.md). **Сделано:** M1 visibility scope (input/reverse/global) + профильные маски/родители + scope-aware env/навигация (references/implementation/call hierarchy/rename видят зависимый `tR_Custom`, unrelated `OneShot` исключён) + ERROR дублей plain-классов (project/project оба, project/dep проект, modded/#ifdef не дубль); M2 `Class.Method`/`--class` (self+предки+неявный `Class`, `origin|parent × inherit|modded`, без потомков) и `--container`; M3 `workspace/symbol` project-first + фильтры/cap + custom-команда `enforceScriptLsp.workspaceSymbols` (стандартный ответ без extra-полей); M4 CLI `--scope/--class/--container/--module/--exact/--kind/--limit`, dotted `Class.Method`, fallback+warning, JSON/batch/hint; Rust 461 passed, Python 59 OK; слоёный env (dependency base + overlay) вернул batch perf (3.1 с vs 377 с); E2E baseline `references` 5 (2 в `tR_Custom`), `implementation` 1, `rename` 5 edits, `symbols OSD_ObjectiveDispatch.Check` base+modded, `Class.Cast parent:inherit`, `ObjIntersect.View` fallback, дубли 0 ERROR (кроме обоснованных +4 warning в botorama: `loadout` использует `dmAISurvivorBase` без `dmBotorama_Core` в requiredAddons). |
| [multiline-logical-or-after-return-not-flagged](2026-12-24-multiline-logical-or-after-return-not-flagged.md) | ✅ Исправлено | `return actionName == A\n    || actionName == B;` — LSP `diagnostics` 0/0 (client/server), компилятор Enforce: `Missing ';' at the end of line`, `Unknown type '||'`, `Can't compile "World" script module!` → краш сервера (`OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c:165-168`). Калибровка DayZServer 1.30 (40 кейсов): newline завершает выражение; ошибки дают leading/trailing `||`/`&&`, варианты в скобках (`return (a\n || b);`, `if (a\n || b)`) и ведущие `+`/`==`. | LSP-парсер трактует newline как whitespace; добавлено lint-правило `line-break-around-logical-operator` (ERROR) в `src/lint.rs`: leading/trailing `||`/`&&`, с сообщением «keep whole expression on one line or use an if-chain»; многострочные вызовы после `(`/`,` не флагуются (подтверждено компилятором), скобки не спасают. Rust 473 passed, Python 59 OK; E2E `Bad.c` → 3 ERROR в обоих профилях, `Good.c` → 0; регресс 4 репо × 2 профиля — added 0; детали — `docs/research/enforce-expression-newline-calibration.md`; деплой sha256 `{sha}`. |

---

## Работа второго прохода (профили, type-checking, калибровка, инфраструктура)

> Рабочий бинарник `/opt/enf-lsp/enforce-script-lsp` и запущенный LSP **не трогались**
> (параллельная работа). Все проверки — на изолированном тестовом бинарнике
> (`CARGO_TARGET_DIR=/tmp/opencode/enf-lsp-dev-target`), уникальных temp-каталогах и
> отдельном экземпляре DayZServer на порту `2033`. Деплой/рестарт рабочего LSP выполнен
> отдельно (см. «Документация и тесты» ниже).

### 1. `#ifdef`, defines и профили

- **`src/lexer.rs`**: `#define NAME`/`#undef NAME` внутри активных веток.
- **`src/workspace.rs`**:
  - `config.cpp` собираются и под `dependencyRoots` (Expansion/COT/фреймворки) — их
    `defines[]` попадают в `defines_for`; но их `files[]` не добавляются в `compiled_dirs`
    (чтобы не индексировать dependency-файлы дважды);
  - сбор `#define` из preload/`*_Defines.c` (`*Preload*`-каталоги, `defines.c`) с учётом
    `#ifdef`-обёрток и fixpoint-проходов;
  - `build_with_overrides(..., overrides)` — пересборка с несохранённым текстом открытого
    `config.cpp`.
- **`src/lsp.rs`**:
  - `LaunchConfig`: `defaultDefines`, `serverDefines`, `clientDefines`, `activeProfile`.
    Профиль `server` по умолчанию добавляет `SERVER`, если явный `serverDefines` пуст;
  - диагностика открытого файла — строго по активному профилю;
  - `SymbolIndex::build_lenient(&[client_ws, server_ws])`: файл парсится один раз на каждый
    уникальный набор defines; дедупликация определений/использований по `(uri, span)` —
    обе ветки `#ifdef SERVER` доступны для goto/hover/навигации без дублирования;
  - `workspace/executeCommand` `enforceScriptLsp.setDefinesProfile` (аргумент `"client"`/
    `"server"` или `{profile: ...}`): пересобирает активный workspace и пере-анализирует
    открытые документы без перезапуска (индекс остаётся lenient-union);
  - `config.cpp` hot reload: `didChange`/`didOpen` + `didChangeWatchedFiles` → debounce
    400 мс → `Workspace::build_with_overrides` + lenient index + re-analysis открытых файлов;
  - `workspaceFolders`: `rootUri` или первый `workspaceFolders` как root.
- **`editor/vscode/extension.js` + `package.json`**: настройки `serverDefines`,
  `clientDefines`, `activeProfile`, `lintMaxConcat`, `lintMaxLogical`; watcher
  `**/config.cpp`; команда `Enforce Script: Set Defines Profile`.
- **`tools/lsp_query.py`** (и `/opt/enf-lsp/lsp_query.py`): `--profile client|server`,
  `--server-define NAME`, `--server-defines A,B`, `--max-concat N`, `--max-logical N`;
  чтение `serverDefines`/`clientDefines`/`activeProfile`/`lintMax*` из
  `.vscode/settings.json`; дефолт `serverDefines = ["SERVER"]` при отсутствии ключа.
- **Hover fallback**: при синтаксическом `obj.member` и отсутствии AST-узла (неактивный
  `#ifdef`) hover возвращает `None`, а не одноимённый глобальный символ.

### 2. Type-checking

- `Symbol.parameters` (структурированные параметры) + `GlobalEnvironment` хранит
  `class_member_types`, `class_member_params`, `global_function_types`,
  `global_function_params`, `ambiguous_functions`, `ambiguous_members`.
- Проверки:
  - инициализатор переменной/поля: `Incompatible type: cannot initialize '...' with '...'`;
  - присваивание `=`: `Incompatible type in assignment`;
  - аргументы вызова: `Incompatible parameter '<имя>' (expected '...', got '...')`;
  - `return`: `Incompatible return type`;
  - `void` в параметре натива (`Serializer.Read(void value_in)`) — wildcard «любое значение»;
  - `Target.Cast(x)` возвращает целевой тип; `Cast`/`CastTo` через неявный корень `Class`
    не считаются отсутствующими;
  - неизвестные/динамические/шаблонные типы, `auto`, перегрузки — пропускаются
    (консервативно, без ложных).
- Проверено на временной копии `OneShotDevaliada` (реальные dependencyRoots):
  `OSD_QuestBotRegistry.c`, `OSD_QuestModule.c`, `OSD_QuestAdminMenu.c` — `0 errors, 0 warnings`;
  `hover` по `Cast` резолвится в `Class`.
- `Bad type 'OSD_JsonConfig'`: generic static access (`Cfg<Data>.Load(d)`) проверен — ложных
  нет; отдельный diagnostic для «Bad type» не добавлялся, т.к. воспроизвести его на текущем
  коде/сниппете не удалось (вероятно каскад после Formula too complex).

### 3. Калибровка `Formula too complex` (изолированный DayZServer, порт 2033)

Метод: временный PBO-мод (собственный Python-PBO writer, без AddonBuilder) + временные
`serverDZ.cfg`/`profiles` в `/tmp/opencode/formula-sweep-*`; на каждый кейс запускался
`./DayZServer ... -mod=@FormulaSweepTmp -port=2033`, ожидался `Module: World; loaded` или
`Formula too complex`, затем процесс убивался по PID (рабочий сервер на 2302 не затрагивался;
временный symlink `@FormulaSweepTmp` удалялся). Один кейс ≈ 6–7 с.

Результаты (N = число операторов, операндов N+1):

| Выражение | Контекст | Результат |
|---|---|---|
| `+` (single line) | `string r = ...;` | OK при N=6,8,10,12,14,16; `Formula too complex` при N=18,20 |
| `+` (single line) | `Take(...)` | OK при N=6,8,10,12,14; `Formula too complex` при N=16,18,20 |
| `+` (переносы строк) | любой | ошибка компиляции уже при N≥6 — переносы строк внутри выражения запрещены языком (см. codeguide), это не `Formula too complex` |
| `||` | `bool r = ...;` | OK при N=6..16; `Formula too complex` при N=18,20,22,24 |
| `&&` | `bool r = ...;` | OK при N=6..14; `Formula too complex` при N=16,18,20,22,24 |

Вывод: текущие defaults `max_concat = 15` (флагует >15, т.е. с 16) ловят самый ранний
подтверждённый `+`-фейл (16 в аргументе вызова) с запасом 2 для присваивания (фейл на 18);
`max_logical = 8` остаётся консервативным (реальные фейлы `||` на 18, `&&` на 16; пороги
настраиваемые). Тестовые кейсы зафиксированы в unit-тестах (`lint.rs`), включая
19-операндный `+` из фидбэка.

### 4. Документация и тесты

- `tests`/unit: `CARGO_TARGET_DIR=/tmp/opencode/enf-lsp-dev-target cargo test` →
  **206 passed, 0 failed, 1 ignored** (+2 теста: vector-арифметика и дубли класса по модулям).
- Все temp-пути тестов — уникальные (`TestTempDir` в `workspace.rs`), без фиксированных
  `/tmp`-имён. Ручные E2E — только своим debug-бинарником и временными фикстурами.
- Обновлены `README.md`, `AGENTS.md` (форк) и гайды botorama:
  `docs/codeguide.md` (секция LSP), `docs/ai-testing-guide.md` §7,
  `.opencode/agent/dayz-dev.md` + глобальная копия `~/.config/opencode/agent/dayz-dev.md`.
- `lsp_query.py` в репозитории и `/opt/enf-lsp/lsp_query.py` синхронизированы.
- **Деплой:** release-бинарник собран в `/tmp/opencode/enf-lsp-release-target` и
  атомарно установлен в `/opt/enf-lsp/enforce-script-lsp`; старые LSP-процессы
  (`enforce-script-lsp --stdio`) перезапущены (новый процесс подхватил новый inode).
  Миграция конфигов: `serverDefines: ["SERVER"]`, `clientDefines: []`,
  `activeProfile: "client"` добавлены в `.vscode/settings.json` `dayz-devaliada` и
  `botorama`, а также в `~/.config/opencode/opencode.jsonc`.
- **Повторный деплой (фиксы feedback 2026-12-19):** бинарник
  `/opt/enf-lsp/enforce-script-lsp` sha256
  `8660296cb0d79498f5ab0d223ea4997d41a8679b5bce988011714b7c88afb717`; LSP-процесс
  перезапущен и использует новый inode. Проверка: `OSD_QuestModule.c` (server,
  монорепо) — 0 errors; `OSD_QuestHUD.c` / `OSD_QuestAdminMenu.c` (client) — 0 errors.
- **Деплой layout-валидации (2026-12-19):** бинарник `/opt/enf-lsp/enforce-script-lsp`
  sha256 `430deb7b379b713b2b2e1ea0d24850807b67f4bbda86e7ff88dccff2adf893fb`;
  LSP-процесс остановлен (VS Code перезапустит лениво). Проверка после деплоя:
  `OSD_QuestAdminMenu.layout` — 0 errors/0 warnings; `OSD_QuestModule.c` (server) и
  `OSD_QuestHUD.c` (client) — 0 errors.

---

## Для разработчика: чеклист проверки полноты фикса

После деплоя (когда параллельная работа завершится) и рестарта LSP:

1. **Профили client/server:**
   - `lsp_query.py --root <project> diagnostics <file>` (client) и
     `--profile server diagnostics <file>`; серверная ветка `#ifdef SERVER` должна
     проверяться только при `server`; клиентская `#ifndef SERVER` — при `client`.
   - `--profile server` без явного `serverDefines` должен включать `SERVER` по умолчанию;
     `--server-defines "SERVER,NO_GUI"`/settings `enforceScriptLsp.serverDefines` — расширять.
   - В VS Code: команда `Enforce Script: Set Defines Profile` переключает профиль без
     перезапуска сервера; diagnostics пересчитываются.
   - Проверить оба профиля на `dmPCOTModule.c` (`JM_COT`), `OSD_Module` (`SERVER`/`OSD_QUEST_DEBUG`),
     Expansion `#ifdef EXPANSIONMOD*`; `--verbose` показывает root/settings/defines/profile.
2. **Auto-defines/lenient index:** `1_core/proto/enscript.c` парсится 0 errors;
   `defines[]` из dependency `config.cpp` и `#define` из `*_Defines.c`/preload попадают в
   `defines_for`; goto/hover находят символы из обеих веток `#ifdef SERVER` без дублей
   find-references.
3. **Type-checking:** на фикстуре:
   - `string a = s.ToLower();` → ERROR; `NeedString(s.ToLower())` → `Incompatible parameter`;
   - `string b = s;`, `int n = s.ToLower();`, `NeedString(s)` — без ошибок;
   - `obj.IsSetForDeletion()` на `Object` → `Undefined member`;
   - `array<string>.Contains` → ошибка, `.Find`/`.Count` — ок; `ButtonWidget.Hide` — ошибка,
     `.Show(false)` — ок;
   - `Serializer.Read(n)` (`void` param) — без ошибки;
   - generic static `Cfg<Data>.Load(d)` — без ложных ошибок; перегруженные функции/методы
     не дают ложных `Incompatible parameter`; неизвестные типы без dependencyRoots — молчат.
4. **Дубли:** два `foreach` с одинаковыми `pid`/`pd` → ошибки на строке второго `foreach`
   с `previous declaration at line ...`; два `int x` — одна ошибка на втором объявлении.
5. **Hover:** `GetGame().GetPlayers(...)` → сигнатура с `out array<Man> players`;
   `CallLater(...)` → параметры; `ToLower()` → возврат `int`; в неактивной `#ifdef`-ветке
   hover на `o.GetScreenSize` не показывает одноимённый глобальный символ.
6. **config.cpp hot reload:** открыть файл, отсутствующий в `files[]` → warning; изменить
   `config.cpp` (в редакторе без сохранения или на диске с watcher) → через ~0.4–1 с warning
   исчезает, символы нового каталога резолвятся без перезапуска.
7. **workspaceFolders:** инициализация без `rootUri`, но с `workspaceFolders` — workspace
   строится (unit-тест + E2E).
8. **Formula thresholds:** `--max-concat 5`/settings меняет поведение линта; при дефолте
   16 `+` в аргументе и 18 в присваивании диагностируются, 15 — нет (по таблице выше).

---

## Что остаётся (актуализировано 2026-12-20)

1. **Валидация `.layout`:** реализованы структура/атрибуты/styles/`scriptclass`/
   `ScriptParamsClass`, `layout` template path, `CreateWidgets`/`FindAnyWidget` кросс-файловые
   проверки (с шаблонами и prefix-алиасами `config.cpp`), completion (`style`, `scriptclass`) и
   goto (`style`/`scriptclass`/`layout`). Остаётся: hover/quick fixes, `.imageset`/шрифты,
   goto/completion по виджетам из `.c`.
2. **Type-checking:** `out`/`inout` lvalue- и type-проверка, подстановка пользовательских
   генерик-классов (`Box<T>`), вывод `auto` из инициализаторов и `out`-параметров, разрешение
   typedef-алиасов (`TStringArray`) — реализованы. Остаётся: generic typedef-алиасы в навигации
   LSP, разрешение перегрузок, `Bad type` (если воспроизведётся на компиляторе).
3. **Defines/`#ifdef`:** профили только `client`/`server`; произвольные наборы define'ов —
   через CLI/settings; парсинг `script_*.log` для автосбора defines не реализован
   (используются config/preload/settings).
4. **Производительность:** in-memory `GlobalEnvironment` cache, usages только для
   project-файлов по умолчанию, параллельный парсинг + directive-scan, persistent dependency
   snapshot cache (`src/cache.rs`, формат v5), perf-логи и `tools/perf_report.py`. Полный
   per-file cache для зависимостей не делали.
5. **Мелкое:** `workspaceFolders` поддерживает только первый folder (не multi-root);
   пост-обработка `config.cpp` watcher'ом зависит от клиента (VS Code поддержан в extension).
6. **Закрыто ранее:** `vector * float` false-positive type-checking и дублирующийся класс
   в разных модах монорепо — исправлены и задеплоены (см. таблицу и разделы выше).
