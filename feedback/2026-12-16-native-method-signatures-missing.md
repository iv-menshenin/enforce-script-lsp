# LSP не знает сигнатур нативных методов (GetPlayers/CallLater/…)

- **Дата**: 2026-12-16
- **Источник**: атом 2 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `hover` / `goto`
- **Severity**: improvement

## Симптом
`hover` на нативных движковых методах `GetGame().GetPlayers(...)` / `GetCallQueue(...)` /
`CallLater(...)` возвращает `(no hover info)` — сигнатуры нет, приходится сверять по ванили вручную.

## Ожидание
Чтобы в индексе LSP были сигнатуры хотя бы часто используемых нативов. Конкретные примеры,
которые пришлось сверять вручную:
- `proto native void GetPlayers(out array<Man> players);`  (НЕ возврат массива — `out`-параметр)
- `GetCallQueue(CALL_CATEGORY_SYSTEM)` → `CallQueue`; `CallLater(method, ms, repeating)`

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:58`

```c
array<Man> players = new array<Man>();
GetGame().GetPlayers(players);   // hover по GetPlayers → (no hover info)
```

## Заметки
Низкий приоритет. Реальная боль — не «нет hover», а то, что без сигнатуры легко ошибиться
с `out`-семантикой (`GetPlayers` принимает `out`, а не возвращает массив).
