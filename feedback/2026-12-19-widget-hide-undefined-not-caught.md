# diagnostics не ловит `Widget.Hide()` (метод отсутствует у `Widget`/`ButtonWidget`)

- **Дата**: 2026-12-19
- **Источник**: клиентский краш Mission-модуля (пользовательский запуск DayZ), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: critical (клиент не компилирует Mission-модуль: `Can't compile "Mission" script module!`)

## Симптом
`diagnostics` по `OneShotDevaliada/5_Mission/GUI/OSD_QuestAdminMenu.c` — **0 errors, 0 warnings**.
Клиент:
```
SCRIPT (E): @"OneShotDevaliada/5_Mission/gui/osd_questadminmenu.c,296": Undefined function 'ButtonWidget.Hide'
SCRIPT (E): @"OneShotDevaliada/5_Mission/gui/osd_questadminmenu.c,298": Undefined function 'ButtonWidget.Hide'
SCRIPT (E): @"OneShotDevaliada/5_Mission/gui/osd_questadminmenu.c,300": Undefined function 'ButtonWidget.Hide'
SCRIPT (E): @"OneShotDevaliada/5_Mission/gui/osd_questadminmenu.c,302": Undefined function 'ButtonWidget.Hide'
SCRIPT (E): Can't compile "Mission" script module!
```
Код (до фикса):
```c
void HideActionButtons()
{
    if (m_AcceptButton)
        m_AcceptButton.Hide();      // Widget не имеет Hide()
    if (m_CancelButton)
        m_CancelButton.Hide();
    if (m_TurnInButton)
        m_TurnInButton.Hide();
    if (m_DetailButton)
        m_DetailButton.Hide();
}
```
Правильно: `m_AcceptButton.Show(false);` (и т.д.) — `Widget.Show(bool)` есть; `Hide()` нет.

## Ожидание
Обращение к несуществующему методу `Widget`/`ButtonWidget` (`Hide`) должно давать
diagnostic `undefined function` с подсказкой `Show(false)`.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/5_Mission/GUI/OSD_QuestAdminMenu.c`
  (`HideActionButtons`, строки ~294–303 до фикса); клиентский рантайм-лог
  `script_2026-12-19_13-53-20.log` / RPT `DayZ_x64_2026-12-19_13-53-20.RPT:408-412`.
- Проблема проявилась только на клиенте: файл под `#ifndef SERVER`, а сервер (`SERVER` define)
  эту ветку не компилирует — LSP не увидел ошибку ни на одной ветке.
- Прото `Widget` — `1_core/proto/enwidgets.c` (`Show`, `SetVisible`; `Hide` отсутствует).

## Заметки
- Очередное подтверждение `2026-12-19-ifdef-branches-and-defines-not-checked.md` (без проверки
  `#ifndef SERVER`-ветки ошибки клиентского Mission-модуля не видны на серверной сборке) и
  `2026-12-16-undefined-method-not-caught.md` (методы stdlib/нативных классов не проверяются).

## Статус после ответа LSP-разработчика (index.md)
- Root-проблема исправлена (`lsp_query.py` автоопределяет root; `.vscode/settings.json` обновлён: COT root + Expansion defines).
- Проверено с корректным root: `diagnostics` всё ещё 0 errors — это остаётся реальным пробелом type-checking / проверки существования членов (P0 в index.md), не артефактом root.
- Для серверных веток в `dayz-devaliada` `SERVER` не задан в defaultDefines — запускать `--define SERVER` (и без него для клиентских `#ifndef SERVER`).
