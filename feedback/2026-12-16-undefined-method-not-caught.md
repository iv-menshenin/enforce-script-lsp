# diagnostics не ловит обращение к несуществующему методу базового типа (`array.Contains`)

- **Дата**: 2026-12-16
- **Источник**: атом 4 реврайта квестов (dayz-dev), `OneShotDevaliada`
- **Команда LSP**: `diagnostics`
- **Severity**: critical (рантайм-падение)

## Симптом
`diagnostics` — **0 errors / 0 warnings**, но код звал `array<string>.Contains(x)` — метод,
которого у `array<T>` НЕТ (`Contains` есть только у `map<K,V>` и `set<T>`). В рантайме —
«Undefined function» / падение модуля.

## Ожидание
Обращение к несуществующему члену/методу типа (хотя бы для базовых `array/map/set/string`)
должно давать diagnostic (`undefined member`/`no such method`).

## Минимальное воспроизведение
```c
ref array<string> m_CompleteObjectives = new array<string>();
...
if (m_CompleteObjectives.Contains(objID))  // array НЕ имеет Contains → должно быть diagnostic
```

Правильная идиома: `m_CompleteObjectives.Find(objID) >= 0`.

## Заметки
- Это **третий подряд** рантайм-only класс ошибок, пропускаемый LSP:
  1. `undefined field` (`objective.Completed`) — см. `2026-12-16-undefined-field-not-caught.md`;
  2. `multiple declaration` foreach-переменной — см. `2026-12-16-multiple-declaration-not-caught.md`;
  3. `undefined method` (`array.Contains`) — этот файл.
- Все три ловятся только рантайм-компилятором на старте сервера, AddonBuilder молчит.
- Полезно: семантическая проверка «существует ли метод/поле» хотя бы для stdlib-контейнеров
  (`array/map/set/string`), а не только для классов мода.
