# Позиции из `symbols`/`document-symbols` указывают на тип/ключевое слово, а не на имя символа

- **Дата**: 2026-12-23
- **Источник**: проверка скилла `lsp-investigation` на трёх вопросах по `OneShotDevaliada`/`tR_Custom`, оркестратор
- **Команда LSP**: `symbols`, `document-symbols` → `hover`/`references`/`implementation`
- **Severity**: improvement (высокий приоритет для CLI/агентных сценариев; частые ложные запросы)

## Симптом

`symbols <name>` и `document-symbols <file>` печатают позицию **начала диапазона
объявления** (`DocumentSymbol.range.start`), а не имени символа (`selectionRange.start`).
В результате `path:line:col` из вывода нельзя сразу передать в `hover`/`references`/
`implementation`: колонка попадает в тип возврата, `static`/`ref` или тип поля.

Примеры (реальные запросы):

```bash
$ lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada \
    symbols ProcessSpawnObjectivesForInstance --limit 3
Method ProcessSpawnObjectivesForInstance (OSD_QuestModule)
  .../4_World/OSD_QuestModule.c:4400:2

$ lsp_query.py --root ... hover .../OSD_QuestModule.c 4400 2
(class) bool: Class("bool")            # это return type, а не метод

$ lsp_query.py --root ... hover .../OSD_QuestModule.c 4400 7
(method) ProcessSpawnObjectivesForInstance(OSD_QuestInstance inst, ...): Primitive("bool")
```

```bash
$ lsp_query.py --root ... document-symbols .../3_Game/OSD_QuestObjective.c
Field SpawnItemsOnActivation 28:6

$ lsp_query.py --root ... hover .../OSD_QuestObjective.c 28 55
(field) SpawnItemsOnActivation: Template("array", [Class("OSD_QuestSpawnItem")])
```

`document-symbols` для `OSD_ObjectiveDispatch.c`: `Method FindData 6:9` — колонка 9 это
`OSD_ObjectiveData` (тип возврата), имя метода на колонке 27. Запрос
`references ... 6 14` вернул не ссылки на метод, а **все использования типа**
`OSD_ObjectiveData` по проекту, без предупреждения (это валидный символ типа).

Иногда CLI даёт подсказку, но только при попадании в идентификатор:

```
lsp_query hint: 4400:2 is inside identifier 'bool' (col 2); no references for this symbol here
```

Для `hover` на `4400:2` подсказки нет — возвращается `(class) bool` как валидный ответ.

## Ожидание

1. `symbols`/`document-symbols` по умолчанию печатают **имя-позицию**
   (`selectionRange.start`, как в LSP `DocumentSymbol`) либо печатают обе:
   `file:line:col` (name) и отдельно `range`/`decl` при необходимости.
   Тогда вывод `.c:4400:7` сразу пригоден для `references`/`implementation`/`hover`.
2. В `references`/`implementation`/`hover` — авто-резолв объявления, если позиция
   попала в signature-start (return type/`static`/`ref`) на строке объявления, или
   явная подсказка: `position is inside return type 'bool'; symbol name is at col 7`.
3. Если `references` разрешился в **тип** (например, `OSD_ObjectiveData`), а не в
   метод/поле, — полезно явно писать в выводе, какой именно символ резолвится
   (`resolved: class OSD_ObjectiveData`), чтобы не принять usages типа за usages метода.

## Минимальное воспроизведение

- `symbols ProcessSpawnObjectivesForInstance` → `OSD_QuestModule.c:4400:2`;
  `hover 4400:2` → `(class) bool`; имя метода на `4400:7`.
- `symbols FindData` → `OSD_ObjectiveDispatch.c:6:9` (тип `OSD_ObjectiveData`),
  имя на `:6:27`; `references 6:14` → использования типа, не метода.
- `document-symbols OSD_QuestObjective.c` → `SpawnItemsOnActivation 28:6`;
  имя поля на `28:55`.

## Заметки

- Связано с `2026-12-20-hover-function-param-empty.md` (закрыт как «неверная колонка»):
  проблема не в конкретном запросе, а в том, что **сам вывод `symbols`/`document-symbols`
  систематически даёт не ту колонку** для навигационных команд. Если name-позиция
  недоступна, стоит хотя бы добавить `--name-position`/`--json` с обоими диапазонами.

## Что сделано (2026-12-23)

| Что | Реализация |
|---|---|
| `document-symbols` | `src/lsp.rs`: `selection_range` = `name_span` (class/field/method/enum/variant/function), `range` = полный span объявления (`document_symbols_from_program` / `class_to_document_symbol`). |
| `symbols` (`workspace/symbol`) | `workspace_symbols`: `location.range` из `index.name_span_for_symbol(uri, sym)`, fallback `sym.span` для dependency-корней (там name-спаны не кэшируются); дедупликация/сортировка сохранены. |
| Hint / `--follow-declaration` | `tools/lsp_query.py`: для `hover`/`references`/`implementation`/`goto`/`type-definition` при позиции в сигнатуре объявления (`range` содержит позицию, `selectionRange` — нет) печатается `lsp_query hint: position L:C is inside declaration signature of '<name>' (..., name at L2:C2)` в stderr; `--follow-declaration` автоматически переходит к имени (JSON: `followed_from`). |
| `resolved:` | `references` печатает `resolved: <краткая hover-сводка>` перед локациями (JSON/batch — поле `resolved`), чтобы usages типа не путать с usages метода. |

Проверка: unit **363 passed, 0 failed, 1 ignored** (+3 теста: `test_document_symbols_use_name_ranges`, `test_workspace_symbols_use_name_ranges`, `test_workspace_symbols_fallback_without_name_span`); E2E на `examples/tutorial-mod`: `Method SetHealth 20:7`, `Field m_Health 8:6`; на `dayz-devaliada`: `symbols ProcessSpawnObjectivesForInstance` → `OSD_QuestModule.c:4421:7`, `symbols FindData` → `OSD_ObjectiveDispatch.c:6:27`. Ограничение: `symbols` для символов dependency-корней (без name-спанов) откатывается к началу объявления.
