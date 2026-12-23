# Предложение по CLI/серверу: `--enclosing` контекст для `references` и batch/JSON-режим `lsp_query.py`

- **Дата**: 2026-12-23
- **Источник**: проверка скилла `lsp-investigation` (три исследовательских вопроса по `OneShotDevaliada`/`tR_Custom`), оркестратор
- **Команда LSP**: `references`, `implementation`, `document-symbols`
- **Severity**: improvement (низкий/средний приоритет; продуктивность агентных исследований)

## Симптом / боль

При исследовании «что откатится / где читается состояние / кто вызывает метод»
`references` возвращает длинный список `file:line:col` без окружающего контекста:

- `references GetObjectiveState` — 35 ссылок (включая `OSD_QuestModule`,
  `OSD_QuestToastTracker`, GUI, `tR_Custom`);
- `references OSD_QuestInstance.ApplyObjectiveState` — 13 ссылок;
- `references FindObjective` — 16 ссылок.

Чтобы понять, какой метод/функция содержит каждую ссылку (например, отличать
`RefreshAutoObjectivesForInstance` от `CheckClientObjectives`), приходится вручную
сопоставлять `line` с `document-symbols` или читать файл. Также каждый
`lsp_query.py`-вызов — отдельный процесс/инициализация; исследование из ~30–40
запросов делает round-trip-оверhead заметным.

## Предложения

1. **`references`/`implementation`: опция `--enclosing` (или `--context`)**, выводящая
   для каждой ссылки ближайший enclosing-символ:
   ```
   path/File.c:2616:3  [OSD_QuestModule.ProcessTimerObjectivesForInstance]
   path/File.c:2482:46 [OSD_QuestModule.RefreshAutoObjectivesForInstance]
   ```
   Это можно делать через LSP `textDocument/documentSymbol`/`callHierarchy` или
   внутренним индексом; по умолчанию можно оставить текущий формат, `--enclosing`
   включит контекст. Особенно полезно для impact-анализа и аудита computed-vs-stored
   сравнений.
2. **Call hierarchy (если поддерживается/реализуемо на сервере):** команда/флаг
   `incoming-calls`/`outgoing-calls` для метода — сразу «кто вызывает» и «что вызывает
   метод» (с учётом `override`/`modded`/`super`), без ручного обхода `references`.
3. **Batch/JSON-режим `lsp_query.py`:** принять список запросов из stdin/JSONL
   (или подкоманду `batch`) и выполнить их в одном процессе LSP-клиента с выводом
   JSON; это уменьшит оверхед на старт/инициализацию при серии навигационных
   запросов и сделает скилл-рецепты воспроизводимыми скриптами.
4. **Мелочь для длинных `references`:** флаг `--files`/`--count` (агрегация по файлам
   или только итоговый счётчик) — чтобы быстро понять масштаб радиуса изменений до
   детального списка.

## Примеры запросов, где это помогло бы

```bash
# сейчас: 35 строк без контекста
lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada \
  references src/mods/OneShotDevaliada/4_World/OSD_ObjectiveDispatch.c 175 14

# хотелось бы:
# ... --enclosing → file:line:col [Class.Method] + группировка по файлам
```

```bash
# серия запросов в одном процессе:
cat <<'EOF' | lsp_query.py --root ... --batch-jsonl
{"cmd":"hover","file":".../OSD_QuestObjective.c","line":28,"col":55}
{"cmd":"references","file":".../OSD_QuestObjective.c","line":28,"col":55}
EOF
```

## Заметки

- Сервер уже даёт `references`/`implementation`/`document-symbols`; не хватает именно
  контекста/агрегации для больших списков и batch-обёртки для CLI-исследований.
- В скилле `lsp-investigation` это компенсируется батчингом shell-вызовов и ручным
  сопоставлением с `document-symbols`, но с `--enclosing` рецепт был бы короче и
  точнее.

## Что сделано (2026-12-23): F3–F4

| Предложение | Статус | Реализация (`tools/lsp_query.py`) |
|---|---|---|
| `--enclosing` для `references`/`implementation` | ✅ | `path:line:col  [Class.Method]` (для кода уровня класса — `[Class]`, top-level функции — `[Function]`); ближайший символ определяется по `textDocument/documentSymbol` (файлы из результатов открываются лениво, outline кэшируется). В JSON/batch — поле `"enclosing": [...]` (выровнено по `result`, `null` при неразрешении), в batch — поле запроса `"enclosing": true`. `--files`/`--count` приоритетнее детальных строк. |
| Batch/JSON-режим | ✅ | `--json` — одна JSON-строка `{"cmd","ok","result","resolved"?,"hint"?,"enclosing"?}` (ошибки/verbose — в stderr); `--batch-jsonl` — запросы JSONL из stdin в одной LSP-сессии (`id`, `cmd`, `file` относительно `--root`, `line`, `col`, `query`, `new_name`, `apply`, `profile`, `enclosing`), ответ на каждый запрос в том же порядке, ошибка одного запроса не рвёт серию; один `initialize`, ленивое открытие файлов, кэш diagnostics/documentSymbol, корректный `terminate()`. |
| `--files` / `--count` | ✅ | Для `references`/`implementation`: `--files` — группы `N  path` (сортировка по пути), `--count` — только итоговая строка. |
| Hint при позиции в сигнатуре + `resolved:` | ✅ | `hover`/`references`/`implementation`/`goto`/`type-definition`: при попадании в сигнатуру объявления — `lsp_query hint: ...` (stderr) и `--follow-declaration`; `references` печатает `resolved: <hover-сводка>` (JSON/batch — поле `resolved`). |
| Call hierarchy (`incoming-calls`/`outgoing-calls`) | ✅ | `src/lsp.rs`: capability `callHierarchyProvider`, обработчики `textDocument/prepareCallHierarchy`/`callHierarchy/incomingCalls`/`callHierarchy/outgoingCalls` (items: `range` — полный span объявления, `selectionRange` — имя, `data` = `{identity, line}`). `src/index.rs`: `usages_for_identity`, `declaration_for_identity` (методы/функции; приоритет модуля → зависимость → URI), `callable_declaration_at_line`, `incoming_calls_for` (caller'ы по `enclosing_class`/`enclosing_method_line`), `outgoing_calls_for`. `tools/lsp_query.py`: команды `incoming-calls`/`outgoing-calls` (алиасы `incoming`/`outgoing`), human-формат с `from`-локациями (URI caller для outgoing / `from.uri` для incoming), JSON/batch raw result, hint/`--follow-declaration`; Python-тесты форматирования и follow. `super`/override используют общую identity (F2), поэтому `super.Check` виден в incoming/outgoing. |

Дополнительно после ревью: в `--json`/batch поля `files`/`count` дают `"files": [{"path","count"}]`/`"count"`; `--enclosing` не вычисляется при `files`/`count`; неизвестные поля batch возвращают `ok:false`; ошибки single-shot печатаются в stderr с ненулевым exit code; смерть сервера/EOF обрабатывается без ожидания таймаута; добавлены Python unit-тесты (`tools/test_lsp_query.py`, 24 теста).

После ревью F5: override-семейство агрегируется для call hierarchy (`call_hierarchy_family_identities` — `incoming-calls` на `TutorialBase.GetHealth` включает вызов через `TutorialDerived`); `super.Method` в `outgoing` ведёт на базовое/plain объявление, а не на override (в `dayz-devaliada` `outgoing-calls` из modded `Check` → базовый `OSD_ObjectiveDispatch.c:35`); производительность: `usage_names_by_method` (in-memory), группировка caller-lookup'ов, один resolve-контекст; `did_close` dependency-файла сохраняет usages при `indexDependencyUsages=true`; `call_hierarchy_identity_from_item` принимает только `m:`/`g:`.

Ограничения call hierarchy: только методы/функции (поля/локальные/классы — `prepare` → null); вызовы внутри dependency-корней учитываются только при `indexDependencyUsages`; member-вызовы на цепочках/литералах/результатах вызовов (`GetGame().GetWorkspace().CreateWidgets(...)`, `TutorialTextWidget.Cast(...)`) не имеют resolved receiver identity и в call hierarchy не входят.

Проверка после ревью: `incoming-calls TutorialBase.GetHealth (15:6)` → `Init (TutorialMod)` c `from :90:34`; `outgoing-calls` в modded `Check` (`dayz-devaliada`) → `Check` на базовом `OSD_ObjectiveDispatch.c:35:14` (не self); Rust 381 passed, Python 35 tests.

Проверка на `examples/tutorial-mod`: `incoming-calls SetHealth (20:7)` → `Init (TutorialMod)` c `from :76:10`; `outgoing-calls Init (73:7)` → 8 callee (SetHealth/Rename/GetValue/SetValue/DoWork/GetExternalValue/GetHealth/Print) с корректными URI caller; `references m_Health --enclosing` → `[TutorialBase]`, `[TutorialBase.TutorialBase]`, `[TutorialBase.GetHealth]`, `[TutorialBase.SetHealth]`, `[TutorialDerived.GetHealth]`; `implementation GetHealth --enclosing` → `[TutorialDerived.GetHealth]`; `--json`/`--batch-jsonl` возвращают `result` + `resolved`/`enclosing`; ошибки (`unknown cmd`, отсутствующий файл) приходят как `ok:false` без обрыва batch.
