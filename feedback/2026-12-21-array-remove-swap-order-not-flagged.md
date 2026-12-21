# diagnostics не предупреждает об `array.Remove` как swap-remove (потеря порядка)

- **Дата**: 2026-12-21
- **Источник**: разбор бага тостов в `OneShotDevaliada` (клиентский лог + код), оркестратор
- **Команда LSP**: `diagnostics` (client/server) / `lint`
- **Severity**: improvement (warning, не ошибка)

## Симптом
В `OSD_QuestToastTracker.TakeNextToast()` очередь тостов реализована как FIFO:
```c
OSD_QuestToastItem item = m_ToastQueue[0];
m_ToastQueue.Remove(0);
```
В очередь вставали 4 тоста в порядке `[vzyat-lopatu, otpravitsya-v-policiyu, nayti-nozh, nayti-radiyu]`,
а показывались в порядке `vzyat-lopatu → nayti-radiyu → nayti-nozh → otpravitsya-v-policiyu`
(клиентский лог `script_2026-12-21_16-45-29.log`, `toast: enqueue` vs `toast: show`).
Выглядит как гонка/перемешивание, хотя порядок детерминированно портится.

Причина — семантика `array.Remove(int index)` в Enforce Script
(`scripts/1_core/proto/enscript.c`, `class array`):
- `Remove(index)` — **swap-remove**: «The empty position is replaced by last element,
  so removal is quite fast but **do not retain order**»;
- `RemoveOrdered(index)` — «removes element from array, but **retain all elements ordered**».
То есть после `Remove(0)` на место первого элемента встаёт последний, и дальше `[0]` берёт
его. `diagnostics` и линтер об этом молчат — баг ищется только глазами/в рантайме.

## Ожидание (правило линтера)
Добавить lint-правило (warning), условное имя `array-swap-remove-order`:

1. **Удаление головы очереди (основной, почти без ложных срабатываний):**
   вызов `recv.Remove(0)`, где `recv` — `array<T>` (локальная/поле `array<...>`; если тип не
   выведен — всё равно предупреждать, т.к. `Remove(0)` почти всегда означает «взять голову»).
   Сообщение:
   > `array.Remove(0) is a swap-remove: the last element moves into index 0 and the order is
   > lost. Use RemoveOrdered(0) for FIFO/ordered lists.`

2. **Удаление во время обхода того же массива:**
   `recv.Remove(i)` внутри `for (i = ...; i < recv.Count(); i++)` или `foreach (x : recv)`
   (по `recv`, не по копии). После swap-remove на место `i` встаёт последний элемент,
   который при `i++` будет пропущен, а порядок ломается.
   Сообщение:
   > `Removing from an array while iterating corrupts order and may skip elements:
   > Remove(index) swaps the last element into index i. Use RemoveOrdered(i) and adjust the
   > index (or iterate backwards / collect removals and delete after the loop).`

3. **Pop-idiom** (можно как частный случай п.1): в одном блоке чтение `recv[0]`/`recv.Get(0)`
   и затем `recv.Remove(0)`.

Не флагать: `RemoveOrdered(...)`; `Remove(i)` на массиве, где порядок не важен (bag/набор
сущностей, swap-remove — намеренная оптимизация); по возможности предусмотреть подавление
inline-комментарием/аннотацией.

## Минимальное воспроизведение / места в коде
- `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestToastTracker.c:70`
  (`m_ToastQueue.Remove(0)` после `m_ToastQueue[0]`);
- `dayz-devaliada/src/mods/OneShotDevaliada/4_World/OSD_QuestModule.c:2056`
  (`m_FileList.Remove(0)` в `while (Count() > 0)`), `:6202`, `:6212`, `:6222`
  (`m_TipQueue.Remove(0)` — FIFO-очередь подсказок);
- `dayz-devaliada/src/mods/ColdZero/3_Game/ColdZeroHitBridge.c:43`
  (`s_Pending.Remove(0)` — очередь хитов).
- Ванильная документация семантики: `scripts/1_core/proto/enscript.c:463` (`Remove`) и
  `RemoveOrdered` рядом.

## Заметки
- `Remove` не возвращает удалённый элемент и не сдвигает хвост — это не C++ `erase`/JS `splice`.
- Правило чисто синтаксическое/типовое, не требует запуска сервера; ловит целый класс
  «очередь ведёт себя как перемешивание».
