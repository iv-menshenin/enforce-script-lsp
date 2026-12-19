# diagnostics не ловит вызов метода на строковом литерале (`"ItemBase".ToType()`)

- **Дата**: 2026-12-19
- **Источник**: `OneShotDevaliada` (`OSD_QuestValidator.c`, `IsInventoryItemClass`), оркестратор
- **Команда LSP**: `lsp_query.py --root ... --profile server diagnostics`
- **Severity**: critical (ошибка компиляции World-модуля, сервер падает при загрузке)

## Симптом
`diagnostics` по `OneShotDevaliada/4_World/OSD_QuestValidator.c` в профиле `server`
(и `client`) — **0 errors, 0 warnings**. Серверный компилятор:
```
SCRIPT (E): @"OneShotDevaliada/4_World/osd_questvalidator.c,719": Undefined function 'ItemBase.ToType'
SCRIPT (E): Can't compile "World" script module!
```
Код (строка ~719):
```c
typename itemType = "ItemBase".ToType();
```
`ToType()` — метод `string` (`1_core/proto/enstring.c` / `enscript.c`), в Enfusion
вызывать его на строковом литерале нельзя (компилятор воспринимает `"ItemBase"` как
имя типа/класса и ищет `ItemBase.ToType`). Рабочая идиома (используется в Expansion,
`ExpansionStatic.c:1474`):
```c
string itemClassName = "ItemBase";
typename itemType = itemClassName.ToType();
```
После замены на локальную переменную модуль компилируется.

## Ожидание
- `diagnostics` должен выдавать ERROR на `"literal".Method(...)` (как минимум для
  встроенных методов `string` вроде `ToType()`, `ToLower()` и т.п.):
  `Undefined function 'ItemBase.ToType'` / `Cannot call method on string literal`.
- `hover`/`goto` по `ToType()` на литерале должен либо резолвиться в `string.ToType()`,
  либо явно сообщать, что вызов на литерале невалиден.

## Минимальное воспроизведение
```c
void Test()
{
    typename itemType = "ItemBase".ToType();
}
```
Ожидаемый результат компилятора: `Undefined function 'ItemBase.ToType'`.
LSP-диагностика: сейчас 0 errors.

## Заметки
- LSP с кэшем отвечает быстро (~0.7 с), но этот случай пропущен в обоих профилях.
- Связано с `2026-12-16-undefined-method-not-caught.md` (проверка методов по типу
  получателя), но здесь получатель — строковый литерал, а не типизированная переменная;
  отдельный случай для парсера/семантики literal-member-call.

## Статус после ответа LSP-разработчика (index.md)
- **Исправлено:** семантический анализ помечает вызов метода на строковом литерале: `"ItemBase".ToType()` → `ERROR: Cannot call method 'ToType' on string literal "ItemBase" (undefined function 'ItemBase.ToType'; assign the string to a variable first)`. Вызов на строковой переменной (`string s = "ItemBase"; s.ToType();`) не флагуется. Hover/goto по `ToType` на литерале резолвятся в `string.ToType()`.
- Unit-тест `test_method_call_on_string_literal_is_reported`; проверено в обоих профилях.
