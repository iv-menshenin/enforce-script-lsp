# diagnostics не ловит обращение к несуществующему полю класса

- **Дата**: 2026-12-16
- **Источник**: атом 1 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: critical (рантайм-ошибка загрузки клиента)

## Симптом
`diagnostics` по файлу — **0 errors / 0 warnings**, но после удаления поля `Completed` из
`OSD_QuestObjective` осталось обращение `objective.Completed` в GUI-меню — рантайм-ошибка
загрузки клиента (неопределённое поле). LSP это не показал.

## Ожидание
Обращение к полю, которого нет в классе (`obj.MissingField`), должно давать diagnostic
(`undefined field`/`no such member`).

## Минимальное воспроизведение
- Файл: `dayz-devaliada/src/mods/OneShotDevaliada/5_Mission/GUI/OSD_QuestAdminMenu.c`

```c
// OSD_QuestObjective имел поля ID/Text/Completed; Completed удалён
OSD_QuestObjective objective = ...;
check.SetChecked(objective.Completed);  // Completed больше нет → должно быть diagnostic
```

## Заметки
- LSP валидирует имена типов/переменных, но НЕ обращения к полям классов.
- Поймай LSP это сразу — не пришлось бы ловить рантайм-падением клиента.
- См. также `2026-12-16-multiple-declaration-not-caught.md` — тот же класс «рантайм-only»
  готч, пропускаемых diagnostics.
