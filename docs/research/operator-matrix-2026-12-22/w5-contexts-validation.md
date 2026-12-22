# W5 single-run validation summary

W5 root: `/tmp/opencode/operators-w5-20261222-061448`
Validation root: `/tmp/opencode/operators-w5-20261222-061448/validation`

Метод: 1 кейс = 1 PBO = 1 запуск DayZServer (`--batch-size 1`), 4 воркера, изоляция как в пилоте. Сверка с батчевыми результатами W5: `result_kind`; OK — `print_value`; COMPILE-ERR — `error_text` + содержимое строки исходника в позиции ошибки.

## Итог

- Проверено одиночно (с батчевым сравнением): **178**
- Совпало: **178/178**, расхождений: **0**
- Дополнительно single-only (K1X literal int*vector): 10 кейсов
- Среднее время одиночного запуска: 14.04 с

## По группам проверки

| group | checked | match | mismatch |
|---|---|---|---|
| `K1-compare` | 5 | 5 | 0 |
| `K1-incdec` | 9 | 9 | 0 |
| `K1-known-good-discrepancy` | 10 | 10 | 0 |
| `K1-logical` | 4 | 4 | 0 |
| `K1-numeric-context` | 12 | 12 | 0 |
| `K1-string-plus-natural` | 1 | 1 | 0 |
| `K1-string-plus-vector-ctx` | 5 | 5 | 0 |
| `K1-unary-minus` | 4 | 4 | 0 |
| `K1-unary-not` | 4 | 4 | 0 |
| `K1-unary-tilde` | 2 | 2 | 0 |
| `K1-vec-compare` | 4 | 4 | 0 |
| `K1-vec-scalar` | 6 | 6 | 0 |
| `K1-veclit` | 4 | 4 | 0 |
| `K1-vector-index` | 5 | 5 | 0 |
| `K1-vecvec-context` | 8 | 8 | 0 |
| `K1X` (single-only, без батча) | 10 | — | — |
| `all-K2` | 91 | 91 | 0 |
| `all-K3` | 4 | 4 | 0 |

## Расхождения

**Нет — все одиночные прогоны совпали с батчевыми.**

## K1X: literal int × vector (single-only)

| id | expr | ctx | result | value/error |
|---|---|---|---|---|
| K1X_0001 | `7 * va` | int | OK | `0` |
| K1X_0002 | `7 * va` | float | COMPILE-ERR | `Incompatible parameter 'va'` |
| K1X_0003 | `7 * va` | bool | OK | `false` |
| K1X_0004 | `7 * va` | vector | OK | `<7.000000, 14.000000, 21.000000>` |
| K1X_0005 | `7 * va` | string | COMPILE-ERR | `Incompatible parameter '7'` |
| K1X_0006 | `va * 7` | int | OK | `0` |
| K1X_0007 | `va * 7` | float | COMPILE-ERR | `Incompatible parameter '7'` |
| K1X_0008 | `va * 7` | bool | OK | `false` |
| K1X_0009 | `va * 7` | vector | OK | `<7.000000, 14.000000, 21.000000>` |
| K1X_0010 | `va * 7` | string | COMPILE-ERR | `Incompatible parameter '7'` |

