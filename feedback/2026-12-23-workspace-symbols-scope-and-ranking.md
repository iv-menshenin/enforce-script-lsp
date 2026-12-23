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

## Связанные материалы

- План реализации: [`docs/plans/workspace-symbols-scope-and-class-hierarchy.md`](../docs/plans/workspace-symbols-scope-and-class-hierarchy.md) — согласованная модель scope (`module + requiredAddons + dependencyRoots`), ERROR дублей plain-классов, алгоритм `Class.Method`/`--class` (self + предки + `modded`, включая `Class`, без потомков), фильтры/ранжирование `workspace/symbol` и CLI, custom-команда `enforceScriptLsp.workspaceSymbols`, атомы M1–M4 и критерии приёмки.
- Ранее отмеченное ограничение: `feedback/2026-12-19-multimod-nested-config-not-indexed.md`
  («у `symbols` нет фильтра `--scope`»).
- Обновлённый скилл `lsp-investigation` (botorama + dayz-devaliada): `symbols` — глобальный
  поиск, не доказательство принадлежности классу; для member lookup — `document-symbols`/
  `references`/`hover` с `resolved:`.
