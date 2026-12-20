# hover по цепочке «поле типа Widget → метод» неконсистентен: пусто / `Primitive("void")`

- **Дата**: 2026-12-18
- **Источник**: клиентские логи HUD (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `hover`
- **Severity**: improvement (низкий приоритет)

## Симптом
В `OSD_QuestHUD.c` (метод `Refresh`, блок после `ShowWindow()`) hover ведёт себя по-разному
на соседних строках с одинаковыми по смыслу вызовами нативного `Widget`:

```c
if (m_MainWindow.IsVisible())          // hover по IsVisible() → пусто
    dbgMainVis = "true";
m_MainWindow.GetScreenPos(dbgX, dbgY); // hover по GetScreenPos(...) → пусто
m_MainWindow.GetScreenSize(dbgW, dbgH);// hover по GetScreenSize(...) → Primitive("void")
```

- `hover` на `m_WgtRoot.IsVisible()` — пусто;
- `hover` на `m_MainWindow.GetScreenPos(...)` — пусто;
- `hover` на `m_MainWindow.GetScreenSize(...)` — `Primitive("void")` (нативный метод, скрипт-
  декларации нет: `proto void GetScreenSize(out float width, out float height);` —
  `1_core/proto/enwidgets.c:154`).

## Ожидание
Либо все nativ-методы `Widget` дают одинаковую пометку («native method, no script
signature»), либо резолвится сигнатура из `1_core/proto/enwidgets.c`. Сейчас поведение
непредсказуемо: соседние строки с методами `Widget` ведут себя по-разному.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/5_Mission/GUI/OSD_QuestHUD.c`,
  метод `Refresh()` (блок `#ifdef OSD_QUEST_DEBUG` после `ShowWindow()`; строки ~166–180).
- Поля: `Widget m_MainWindow;` (объявлено в классе `OSD_QuestHUD`), `Widget m_WgtRoot;`
  (унаследовано от `UIScriptedWindow`, `3_game/tools/uiscriptedwindow.c:3`).
- `GetScreenSize` объявлен в `1_core/proto/enwidgets.c:154`; `IsVisible` — `:138`;
  `GetScreenPos` — `:153`.

## Заметки
Возможно, связано с тем, что `m_WgtRoot` и методы базы `UIScriptedWindow` LSP считает
`Undefined identifier` (см. `2026-12-18-module-files-not-indexed.md`): цепочка через
нерезолвленное поле обрывается, а `m_MainWindow` объявлен в самом файле — но и для него
hover нестабилен. Не блокер; важнее Formula-too-complex линт и индексация модулей.

## Повторная проверка (2026-12-20)
В отчёте ревьюера (до компактизации) было воспроизведение:
`lsp_query.py --root /home/devalio/dayz/Work/dayz-devaliada --profile client goto
src/mods/OneShotDevaliada/5_Mission/GUI/OSD_QuestDetailMenu.c 520 11` (и `hover`) →
`(no definition found)` / `(no hover info)` для `TextWidget.GetTextSize`.

На текущем `/opt/enf-lsp/lsp_query.py` (бинарник от 2026-12-19) **не воспроизводится**:
- `hover` → `(method) GetTextSize(out int sx, out int sy): Primitive("void")`;
- `goto` → `DayZ Projects/scripts/1_core/proto/enwidgets.c:210:8`;
- проверено на временном файле в `5_Mission/GUI` под `#ifndef SERVER` (profile client),
  с `TextWidget text = TextWidget.Cast(lineRoot);`, полем `TextWidget`, и внутри
  `#ifdef OSD_QUEST_DEBUG`; `diagnostics` — 0/0. На самом `enwidgets.c:210` hover/goto
  тоже работают.
Сама строка с `GetTextSize` удалена из `OSD_QuestDetailMenu.c` в rework брифинга
(auto-height), поэтому на текущем файле репрод не проверить. Вероятно, отчёт снят на
старом бинарнике/индексе; если повторится — приложить `--verbose` и версию бинарника.
