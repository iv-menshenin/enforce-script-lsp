# diagnostics не ловит `Object.IsSetForDeletion()` (метод есть у `EntityAI`, не у `Object`)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (QuestBots registry), dayz-dev/orchestrator
- **Команда LSP**: `diagnostics`
- **Severity**: critical (ошибка компиляции World-модуля, сервер падает SIGSEGV)

## Симптом
`diagnostics` по `OneShotDevaliada/4_World/OSD_QuestBotRegistry.c` — **0 errors, 0 warnings**.
Серверный компилятор:
```
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questbotregistry.c,34": Undefined function 'Object.IsSetForDeletion'
SCRIPT (E): Can't compile "World" script module!
```
Код:
```c
static void Prune()
{
    ...
    Object obj = s_Bots[i];
    if (!obj || obj.IsSetForDeletion())   // Object не имеет IsSetForDeletion
        s_Bots.Remove(i);
}
```
`IsSetForDeletion()` объявлен в `EntityAI` (`3_game/entities/entityai.c:812`), у `Object` его нет.
Правильно: `EntityAI ent = EntityAI.Cast(obj); if (!ent || ent.IsSetForDeletion()) ...`.

## Ожидание
Обращение к методу/полю, которого нет у статического типа переменной (в т.ч. `Object`),
должно давать diagnostic `undefined member/function` с подсказкой, что метод есть у наследника
(`EntityAI`). Сейчас LSP проверяет методы `array/map/set` хуже (см. `2026-12-16-undefined-method-not-caught.md`),
но и для классов ванили/модов (`Object` → `EntityAI`) проверка не срабатывает.

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestBotRegistry.c` (строка ~34 до фикса).
- Метод: `3_game/entities/entityai.c:812` — `bool IsSetForDeletion()`.
- `Object` объявлен в `3_game/entities/object.c`; иерархия `Object` → `EntityAI` — LSP должен
  знать, что на `Object` метода нет.

## Заметки
- Третий случай за сессию, когда ошибка ловится только рантайм-компилятором (после
  `ToLower()` и `#ifdef`-веток); см. `2026-12-19-tolower-int-return-not-caught.md`,
  `2026-12-19-ifdef-branches-and-defines-not-checked.md`.

## Статус после ответа LSP-разработчика (index.md)
- Root-проблема исправлена (`lsp_query.py` автоопределяет root; `.vscode/settings.json` обновлён: COT root + Expansion defines).
- Проверено с корректным root: `diagnostics` всё ещё 0 errors — это остаётся реальным пробелом type-checking / проверки существования членов (P0 в index.md), не артефактом root.
- Для серверных веток в `dayz-devaliada` `SERVER` не задан в defaultDefines — запускать `--define SERVER` (и без него для клиентских `#ifndef SERVER`).
