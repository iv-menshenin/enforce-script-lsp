# hover не резолвит метод-колбэк в `CallLater`

- **Дата**: 2026-12-16
- **Источник**: атом 1 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `hover`
- **Severity**: improvement (не блокер)

## Симптом
`hover` по аргументу-колбэку `Init` в вызове `CallLater` не резолвится в член класса.

## Ожидание
Аргумент, передаваемый «методом по имени» (function reference), резолвился бы в
метод класса-приёмника (`OSD_QuestModule.Init`).

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:22`

```c
GetGame().GetCallQueue(CALL_CATEGORY_SYSTEM).CallLater(Init, 1000, false);
//                                                    ^^^^ hover сюда → (no hover info)
```

Контекст: `Init` — метод этого же класса `OSD_QuestModule` (объявлен ниже, `#ifdef SERVER`).

## Заметки
`CallLater`/`GetCallQueue` — C++-нативы без скрипт-декларации, поэтому резолв их сигнатуры
LSP не имеет; но аргумент-колбэк мог бы резолвиться по контексту вызывающего класса.
Паттерн `CallLater(<MethodName>, ...)` массовый в DayZ-модах.
