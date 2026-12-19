# hover по нативным движковым методам — пусто (нет сигнатуры)

- **Дата**: 2026-12-16
- **Источник**: атом 1 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `hover`
- **Severity**: improvement (низкий приоритет)

## Симптом
`hover` на нативных движковых методах `GetGame().GetCallQueue(...)` / `CallLater(...)`
возвращает `(no hover info)`.

## Ожидание
Хотя бы пометка «native engine method (no script declaration)» вместо пустого hover —
чтобы отличать «это натив, сигнатуры нет» от «не удалось резолвить».

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:22`

```c
GetGame().GetCallQueue(CALL_CATEGORY_SYSTEM).CallLater(Init, 1000, false);
//       ^^^^^^^^^^^^^^ hover → (no hover info)
//                                            ^^^^^^^^^ hover → (no hover info)
```

## Заметки
Это ожидаемое ограничение (C++-нативы без скрипт-декларации), НЕ баг: важно, что
`diagnostics` при этом корректно НЕ выдаёт ложных `undefined identifier` на эти методы.
Файлю как «nice to have», можно закрыть без действия.
