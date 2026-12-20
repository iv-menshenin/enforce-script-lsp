# Валидация `.layout` файлов DayZ — исследование и правила

Статус: парсер/валидатор реализован в `src/layout.rs` и подключён к LSP
(структурные/атрибутные/style-проверки, ассоциация `.layout` в extension).
Реализованы кросс-файловые проверки `scriptclass` → класс в индексе (L042),
`ScriptParamsClass` → поля с модификатором `reference` (L043), `layout`-шаблоны →
существующий `.layout` (L047), `CreateWidgets(path)` → существующий layout и
`FindAnyWidget("Name")` → виджет в привязанном layout (с учётом шаблонов и
`config.cpp` prefix-алиасов). В `.layout` работают completion (`style`,
`scriptclass`) и goto (`style` → `.styles`, `scriptclass` → класс, `layout` → файл).
Также работает goto из `.c`: `CreateWidgets("path")` → `.layout`, `FindAnyWidget("Name")` →
виджет. Остаются: hover/quick fixes, `.imageset`/шрифты, completion имён виджетов в `.c`.

## Источники

- DayZ Modding Wiki, GUI & Layout:
  - `03-gui-system/01-widget-types` … `03-gui-system/10-advanced-widgets`
  - URL: `https://stardz-team.github.io/DayZ-Modding-Wiki/en/03-gui-system/...`
- `feedback/2026-12-16-layout-not-validated.md`
- Эмпирическая выборка: **986 `.layout` файлов** в `/home/devalio/dayz/Work/**` и
  `/mnt/deep-space/.../DayZ Projects` (vanilla, Expansion, COT, Terje, Dabs, CF,
  botorama, dayz-devaliada, dayz-devaliada-exp) + **4 `.styles` файла**:
  - `DayZ Projects/gui/looknfeel/dayzwidgets.styles` (28 widgets, 128 styles);
  - `DayZ-Expansion-Scripts/DayZExpansion/Core/GUI/looknfeel/expansion_widgets.styles`
    (5 widgets, 8 styles);
  - `DayZ-Dabs-Framework/DabsFramework/GUI/looknfeel/prefabs.styles` (10 widgets, 38 styles);
  - ещё один `.styles` в проектах.

---

## 1. Формат `.layout` (фактическая грамматика)

`.layout` — **не XML**, brace-формат, похожий на `config.cpp`.

```
LayoutFile   := Widget EOF                 // РОВНО один root-widget
Widget       := WidgetClass [ Name ] '{' WidgetBody '}'
WidgetBody   := ( Attribute | Block | ParamsBlock )*
Block        := '{' ( Widget | ParamsBlock )* '}'      // children block
ParamsBlock  := 'ScriptParamsClass' [ Name ] '{' Attribute* '}'
Attribute    := Key ValueTokens?                        // одна строка
Key          := Identifier | QuotedString               // quoted если есть пробелы
ValueTokens  := QuotedString | Number | Identifier ...   // до конца строки
```

Особенности, подтверждённые корпусом:

1. **Root ровно один** — во всех 986 файлах `roots == 1`.
2. Заголовок виджета: `WidgetClass [Name] {`:
   - имя обычно есть (`hdr_named ≈ 22 370`);
   - имя **необязательно** (`hdr_unnamed ≈ 907`); встречаются `GridSpacerWidgetClass {`,
     `TextWidgetClass {`, root `FrameWidgetClass {`;
   - имя может быть **в кавычках** (в editor-generated vanilla layouts:
     `FrameWidgetClass "{000000004A944DF0}" {`);
   - `{` может быть на той же строке или на следующей (32 случая в корпусе);
   - **имя может задаваться атрибутом** `Name "HudFrameWidget"` внутри тела виджета
     (1439 вхождений, 10 vanilla editor-файлов). Для проверки `FindAnyWidget` и дублей
     учитывать `Name`-атрибут как фактическое имя виджета (он переопределяет/задаёт имя
     для editor-generated layout).
3. После атрибутов идёт **блок детей** `{ ... }`; у виджета может быть несколько
   `{ ... }`-блоков (например, children-блок и отдельный params-блок).
4. `ScriptParamsClass { ... }` — параметры для `scriptclass`:
   - может лежать внутри блока `{ ScriptParamsClass { ... } }` (в т.ч. как
     единственный блок, если детей нет);
   - при наличии детей — отдельным **вторым** блоком после children-блока (wiki:
     «never inside it»);
   - внутри — произвольные `Key Value` строки; это **не** атрибуты движка.
5. Атрибуты — по одному на строку, без `;` и `=` (в корпусе таких строк нет).
6. **Line comments `//`** встречаются только в 6 рукописных `.layout`
   (`dayz-devaliada`, «OneShot»); `/* */` нет нигде. Валидатору `//` в конце/начале
   строки нужно игнорировать (вне кавычек), чтобы не ломаться на таких файлах.
7. Без BOM; LF (984) и CRLF (2) — оба варианта валидны.
8. Расширение регистронезависимо: встречается `.Layout`
   (`DayZ-CommunityOnlineTools/JM/COT/GUI/layouts/sidebar_button.Layout`).
9. Шаблоны: атрибут `layout "{GUID}Path/File.layout"` (например
   `EmbededWidgetClass ... { layout "{CB2409D72C1FB385}TerjeCore/Layouts/TerjeWidgetEntityIcon.layout" }`).

---

## 2. Справочники для валидатора

### 2.1. Layout-классы виджетов

Наблюдаются в корпусе (31 класс; всегда с суффиксом `Class`):

`ButtonWidgetClass`, `CanvasWidgetClass`, `CheckBoxWidgetClass`,
`ContentWidgetClass`, `EditBoxWidgetClass`, `EmbededWidgetClass`,
`FrameWidgetClass`, `GridSpacerWidgetClass`, `HtmlWidgetClass`,
`ImageWidgetClass`, `ItemPreviewWidgetClass`, `MapWidgetClass`,
`MultilineEditBoxWidgetClass`, `MultilineTextWidgetClass`, `PanelWidgetClass`,
`PasswordEditBoxWidgetClass`, `PlayerPreviewWidgetClass`, `ProgressBarWidgetClass`,
`RichTextWidgetClass`, `ScrollWidgetClass`, `ServerBrowserWidgetClass`,
`SliderWidgetClass`, `SmartPanelWidgetClass`, `SpacerWidgetClass`,
`TextListboxWidgetClass`, `TextWidgetClass`, `ThreeStateCheckboxWidgetClass`,
`VideoWidgetClass`, `WindowWidgetClass`, `WrapSpacerWidgetClass`,
`XComboBoxWidgetClass`.

Дополнительно из docs/types/styles (likely valid):
`WidgetClass`, `WorkspaceWidgetClass`, `SpacerBaseWidgetClass`,
`SimpleProgressBarWidgetClass`, `SimpleListboxWidgetClass`,
`BaseListboxWidgetClass`, `GenericListboxWidgetClass`,
`UniversalListboxWidgetClass`, `RenderTargetWidgetClass`, `RTTextureWidgetClass`,
`ConsoleWidgetClass`, `BasicGraphWidgetClass`, `RingBufferGraphWidgetClass`,
`TimeBasedGraphWidgetClass`, `TimeBasedGraphWidgetWithAxesWidgetClass`.

Замечания:
- `ScriptParamsClass` — **не** виджет, а блок параметров.
- В коде используются script-классы без `Class` (`TextWidget`, `PanelWidget` нет как
  script-класса — только `Widget`/`PanelWidgetClass` в layout; `FrameWidget` также
  нет script-класса). `XComboBoxWidget`/`XComboBoxWidgetClass`, а TypeID —
  `ComboBoxWidgetTypeID` (не `XComboBoxWidgetTypeID`).
- `Embeded` пишется с одной `d` (engine spelling).

### 2.2. Атрибуты: типы и значения

Всего в корпусе 139 разных имён атрибутов. Ключевые правила:

| Группа | Атрибуты | Формат / значения |
|---|---|---|
| Геометрия | `position`, `size` | 2 числа (`x y` / `w h`); `size` — **неотрицательные** |
| Флаги exact | `hexactpos`, `vexactpos`, `hexactsize`, `vexactsize` | `0` или `1` (0=proportional, 1=pixels) |
| Выравнивание | `halign`, `valign` | `left`/`left_ref`/`center_ref`/`right_ref`; `top`/`top_ref`/`center_ref`/`bottom_ref`/`bottom` |
| Пропорции | `fixaspect` | `none`, `fixwidth`, `inside`, `outside` |
| Цвет | `color`, `"text color"`, `"disabled text color"`, `"Default text color"`, `"outline color"`, `"text outline color"`, `"text shadow color"`, `"shadow color"`, `"background color"` | 4 float `0..1` (`r g b a`) |
| Булевы/флаги | `visible`, `ignorepointer`, `clipchildren`, `inheritalpha`, `keepsafezone`, `draggable`, `disabled`, `"no focus"`, `scaled`, `wrap`, `"no wrap"`, `"exact text"`, `"bold text"`, `"italic text"`, `"fill in"`, `"listen to input"`, `"Scrollbar V/H"`, `"Size To Content H/V"`, `"src alpha"`, `stretch`, `filter`, `"flip u/v"`, `"condense whitespace"`, `"strip newlines"`, `checked`, и др. | `0` / `1` |
| Текст | `text`, `font` | строка в кавычках |
| Текст-размер | `"exact text size"`, `"exact text"`, `"size to text h/v"`, `"text halign/valign"`, `"text sharpness"`, `"bold text"` | см. ниже |
| Изображения | `image0`, `image1`, `imageTexture`, `Mask` | строка в кавычках: `"set:<set> image:<image>"` или путь/`{GUID}...` |
| Изображение-enum | `mode`, `"clamp mode"`, `"stretch mode"` | `mode`: `blend`/`additive`/`opaque`; `clamp`: `clamp`/`wrap`/`border`/`invalid`; `stretch`: `stretch_w_h`/`none`/`fit_w_center`/`fit_h`/`fit_h_center`/`fit_w`/`stretch_h`/`invalid` |
| Спайсеры | `Padding`, `Margin`, `Columns`, `Rows`, `"Size To Content H/V"`, `content_halign/valign` | `Padding/Margin` — целое (1 значение!); `Columns/Rows` — целое; выравнивания `left/center/right`, `top/center/bottom` |
| Слайдер/скролл | `"fill in"`, `"listen to input"`, `"Scrollbar V"`, `"Scrollbar H"`, `"Scrollbar V Left"` | `0`/`1` |
| Кнопка | `switch`, `"switch"`, `text`, `style` | `normal`/`once`/`toggle`; `style` — имя стиля |
| Скрипт | `scriptclass` | строка в кавычках; `""` допустим (939 вхождений) |
| Имя | `Name` | строка в кавычках (editor-generated layouts) |
| Шаблон | `layout` | `"{GUID}...layout"` |
| Служебные | `priority`, `userID`, `nocache`, `pivot`, `rotation`, `"text offset"/text_offset`, `"text spacing"`, `"shadow offset/size"`, `"next up/down/left/right"`, `Progress`, `current`, `minimum`, `maximum`, `step`, `lines`, `text_proportion` и т.п. | числа/строки; см. примеры ниже |

Важные факты по написанию имён:
- **`colums`** (без `n`) — **канонический атрибут движка** для `TextListboxWidget`
  (vanilla: `colums "text;25;text2;75"`). Не «исправлять» на `columns`!
  `Columns` (с большой C) — атрибут `GridSpacerWidget`.
- `text_halign`, `text_offset` (через подчёркивание) — реальные рабочие варианты
  наравне с `"text halign"`, `"text offset"` (215 и 141 вхождение, включая vanilla).
  `text_valign` встретился 1 раз (Dabs) — вероятный алиас/опечатка, проверить.
- Имена с пробелами **обязательно в кавычках**: `"text halign" center`,
  `"exact text" 1`, `"Size To Content V" 1`. Без кавычек движок молча игнорирует
  атрибут (`text halign center` → атрибут `text` со значением `halign center`).
- Атрибуты регистрозависимы по написанию (`Padding`/`Margin`/`Columns` с заглавной,
  `size`/`position` — строчные).

### 2.3. `.styles` и `.imageset` (регистрация в `config.cpp`)

- Фактический формат `.styles` — **XML** (не brace):
  ```xml
  <WidgetStyles>
    <Widget Name="PanelWidget">
      <Style Name="DayZDefaultPanel" Font="..." ImageSet="dayz_gui" Color="...">
        <State Name="Normal"><Item Name="..." Image="..."/></State>
      </Style>
    </Widget>
  </WidgetStyles>
  ```
- Регистрируются в `config.cpp` мода в `CfgMods.<Mod>.defs`:
  ```cpp
  class widgetStyles { files[] = { "MyMod/gui/looknfeel/custom.styles" }; };
  class imageSets    { files[] = { "MyMod/gui/imagesets/my.imageset" }; };
  ```
  (проверено: `DabsFramework/Scripts/config.cpp:44`,
  `DayZExpansion/Core/Scripts/config.cpp:60`; в `dayz.gproj` vanilla также
  перечислены `gui/looknfeel/dayzwidgets.styles`, `widgets.styles`).
- Имена стилей **глобальны** между модами (побеждает загруженный последним).
- `style` в layout ищем среди всех `<Style Name="...">` всех `.styles` (workspace +
  dependencyRoots + vanilla `gui/looknfeel` + `widgetStyles.files[]` из `config.cpp`).
- Эмпирика: глобально неизвестных стилей в корпусе всего 3 — `Expansnion_04`
  (реальная опечатка в Expansion market layout).
- Проверка «стиль существует, но не для этого типа виджета» даёт 11 вхождений в
  корпусе (например `PanelWidgetClass style Colorable` в `botorama/src/pcot/...`,
  `UIDefaultPanel` на Grid/WrapSpacer). Поведение движка при этом не подтверждено —
  держать это warning/info, а не error.

### 2.4. `scriptclass` и `ScriptParamsClass`

- `scriptclass "ClassName"` привязывает виджет к Enforce-классу; движок создаёт
  инстанс и вызывает `OnWidgetScriptInit(Widget w)`.
- `scriptclass ""` — нормально (пустая строка, 939 раз).
- Если класса нет — layout загружается, но обработчик молча не создаётся (gotcha wiki).
  В LSP есть индекс классов → можно давать warning «scriptclass class not found».
- Для событий класс должен наследовать `ScriptedWidgetEventHandler` и вызывать
  `SetHandler(this)` в `OnWidgetScriptInit`; иначе события не приходят.
- `ScriptParamsClass` заполняет только `reference`-поля типов `bool`, `int`, `float`,
  `string` **до** `OnWidgetScriptInit`; вложенные блоки/массивы не поддерживаются;
  неизвестный параметр молча отбрасывается.
- Имена классов `scriptclass` глобальны между модами (префиксуйте).

---

## 3. Правила валидации `.layout` (предлагаемый набор)

### 3.1. Структурные (Error / синтаксис)

| ID | Severity | Правило | Основание |
|---|---|---|---|
| L001 | Error | Незакрытая/лишняя `{` или `}`; указать строку открытия/EOF | feedback, corpus |
| L002 | Error | Незакрытая кавычка в строке | feedback |
| L003 | Error | Нет root-виджета или root-виджетов > 1 (root должен быть ровно один) | 986/986 файлов |
| L004 | Error | Заголовок виджета: токен типа не является `*Class` (например `TextWidget Name {`) → подсказать `TextWidgetClass` | wiki Common Mistakes |
| L005 | Warning/Error | Неизвестный layout-класс `FooWidgetClass` (не из allowlist) — с подсказкой ближайшего известного | wiki/справочник |
| L006 | Error | `ScriptParamsClass`: `ScriptParamsClass` смешан в одном `{}`-блоке с дочерними виджетами (должен быть отдельным блоком; при детях — вторым после children-блока) | wiki |
| L007 | Error | Вложенные `{}` внутри `ScriptParamsClass` / массивы в параметрах (не поддерживаются) | wiki |
| L008 | Error | Атрибут/строка без пары `key value`; мусорные токены вне грамматики | feedback «битый атрибут» |
| L009 | Error | Негативное значение в `size` (`size -1 10`, `size 10 -1`) | wiki «CRITICAL: No Negative Size Values» |
| L010 | Error | Некорректное число/арность для известных атрибутов: `position`/`size` не 2 числа; `color`-атрибуты не 4 числа; `rotation` не 3 числа; `hexact*`/`vexact*`/`visible` и прочие флаги не `0/1` | corpus + wiki; реальный кейс `vexactsize 64` в `PlayerQuestAutocancellation.layout:18` |
| L011 | Warning | Семантически странные, но не падающие значения: `halign top_ref` (20 в Expansion/ColdZero), `valign bottom` (4 в Expansion); `Margin 2 0` (62 в ColdZero `coldzero_field_guide.layout`) — ожидается 1 целое; `text_valign` (1 в Dabs) | corpus; не делать error без проверки движка |

### 3.2. Атрибутные (Warning)

| ID | Severity | Правило | Основание |
|---|---|---|---|
| L020 | Warning | Имя атрибута с пробелами не в кавычках: строка начинается с `text halign ...` / `exact text ...` / `size to text h ...` и т.п. → подсказать `"text halign"` | wiki Common Mistakes (silently ignored) |
| L021 | Warning | Неизвестный атрибут в теле виджета (вне `ScriptParamsClass`): нет в allowlist известных атрибутов → likely typo. В `ScriptParamsClass` любые имена разрешены | corpus (139 имён) |
| L022 | Warning | Атрибут без значения (строка только `key`) | —
| L023 | Warning | `"exact text size"` задан без `"exact text" 1` в этом же виджете (wiki: требует exact text 1). В проекте 6 файлов (`MissionQuestEntry.layout`, `AchievementCategory.layout`, `AchievementEntry.layout` в `dayz-devaliada` и `-exp`) | wiki + корпус |
| L024 | Warning | `scriptclass` без кавычек; `scriptclass` не пустой и класс не найден (LSP: по индексу классов) | wiki gotcha; LSP index |
| L025 | Warning | `layout` не в кавычках / путь не соответствует `{GUID}...layout` / файл не найден (резолв через prefix-map `config.cpp`) | corpus: 6 вхождений |
| L026 | Warning | `Name` / `text` / `font` / `image0` / `scriptclass` / `layout` не в кавычках | corpus: все такие значения quoted |
| L027 | Warning | `image0` неверного формата: начинается с `set:` но без ` image:`; либо путь `.edds/.paa` не существует (опционально, по dependencyRoots) | wiki |
| L028 | Warning | Неизвестный `style` (глобально нет ни в одном `.styles`). Опционально: стиль есть, но не определён для этого script-класса виджета — info/warning с allowlist | corpus: 1 глобальная реальная опечатка `Expansnion_04` |
| L029 | Warning | Дублирующиеся имена виджетов в одном файле (учитывать `Name`-атрибут и header-name; пустые/GUID-имена игнорировать). Vanilla сама содержит 14 файлов с дублями → только warning | wiki + corpus |
| L030 | Warning | Дублирующийся атрибут в одном виджете (кроме случаев, где движок явно перезаписывает) | идея |
| L031 | Info/Warning | `ScriptParamsClass` есть, а `scriptclass` пуст/отсутствует (параметры будут проигнорированы) | wiki gotcha |
| L032 | Info | Глубина вложенности контейнеров > 6; суммарно > 500 виджетов; > 100 элементов списка — предупреждения о производительности | wiki perf |
| L033 | Info | `//`-комментарий в `.layout` (не документирован; встречается в 6 рукописных файлах) | corpus |
| L034 | Info | `ScrollWidget` без `clipchildren 1`; `WrapSpacer`/`GridSpacer` без `Size To Content` при динамическом списке — эвристика, лучше info | wiki containers |

### 3.3. Межфайловые проверки (LSP-специфичные, Warning)

| ID | Проверка |
|---|---|
| L040 | `CreateWidgets("prefix/path/x.layout")` в `.c` → путь существует (резолв по prefix-map из `config.cpp`, регистронезависимо к расширению) |
| L041 | `FindAnyWidget("Name")` / `"next ..."` имена → есть в загружаемом layout (осторожно: программные `SetName`, конкатенация имён, шаблоны `layout`, несколько layout на класс → только эвристика/whitelist) |
| L042 | `scriptclass "X"` → класс `X` есть в индексе (учитывая `modded`/deps) |
| L043 | `ScriptParamsClass` параметры → есть `reference`-поле с тем же именем в классе `scriptclass` (bool/int/float/string) |
| L044 | `style "X"` → стиль определён в `.styles` (глобально; опционально per-widget); источники — `widgetStyles.files[]` из `config.cpp` + vanilla `gui/looknfeel` |
| L045 | `image0 "set:S image:I"` → `.imageset` из `imageSets.files[]` (`config.cpp`) / workspace / dependencyRoots с `Name "S"` и изображением `I` |
| L046 | `font "path"` → файл шрифта есть в dependencyRoots (с осторожностью: шрифты бывают в PBO/аддонах) |
| L047 | `layout "{GUID}path"` → целевой `.layout` найден |
| L048 | Дубликаты имён стилей между `.styles` проекта (глобальный namespace; последний загруженный побеждает) |

---

## 4. Готчи (wiki + эмпирика)

1. **Не XML**, brace-формат; ровно один root-widget.
2. В `.layout` — **layout-классы** (`TextWidgetClass`), в коде — script-классы
   (`TextWidget`). `FrameWidget`/`PanelWidget` script-классов не имеют — работайте как
   с `Widget` (`PanelWidgetClass`/`FrameWidgetClass` только в layout).
3. `XComboBoxWidgetClass` ↔ TypeID `ComboBoxWidgetTypeID` (нет `XComboBoxWidgetTypeID`).
4. **`colums`** — канонический engine-атрибут `TextListboxWidget` (не опечатка,
   не менять на `columns`). `Columns` — это `GridSpacerWidget`.
5. Имена атрибутов с пробелами — только в кавычках; без кавычек молча игнорируются.
6. `hexactpos/vexactpos/hexactsize/vexactsize`: 0=proportional, 1=pixels; дефолты
   зависят от типа → задавайте все 4 явно; смешение дает «уехавший» UI (например
   `size 200` при proportional = 200× ширина родителя).
7. **Отрицательный `size`** — undefined behavior/невидимый/сломанный UI; скрывать
   через `visible 0`.
8. `scaled` влияет только на pixel-размеры; proportional уже масштабируется от родителя.
9. `priority` — только порядок среди siblings; ребёнок всегда рисуется выше родителя;
   для модалок 998–999; в рантайме `SetSort(1024, true)`.
10. `fixaspect` — ключевые слова (`none`/`fixwidth`/`inside`/`outside`), не числа.
11. `WrapSpacerWidget` после `CreateWidgets()`/`Unlink()` требует `Update()`;
    `Size To Content` требует явных размеров у детей/конечного родителя; вложенные
    `Size To Content` могут дать цикл; `GridSpacer` игнорирует `size` детей.
12. `ScrollWidget` — ставить `clipchildren 1`; внутри WrapSpacer нужен явный
    `vexactsize`; `VScrollToPos()` после добавления детей откладывать на кадр
    (`CallLater`); автоскролла нет.
13. `ScriptParamsClass`:
    - только `bool`/`int`/`float`/`string` и только в `reference`-поля;
    - неизвестный параметр молча теряется;
    - при наличии детей — отдельный второй `{}`-блок после children-блока;
    - `scriptclass` с несуществующим классом молча загружается без обработчика;
    - класс без `ScriptedWidgetEventHandler` + `SetHandler(this)` не получает события.
14. `FindAnyWidget()` — строковая связь с layout; опечатка/переименование даёт `null`
    молча; `if (w)`-guard скрывает баг. Учитывать программные виджеты (`SetName`) и
    конкатенацию имён, чтобы не было ложных срабатываний.
15. Editor-generated layout: имя root в header может быть GUID в кавычках, реальное имя
    — в `Name "..."` внутри. Парсер должен принимать оба варианта.
16. `//` комментарии в layout — недокументированы, но встречаются в рукописных файлах;
    `/* */` не встречаются.
17. `.styles` — XML, имена стилей глобальны между модами; стиль, не определённый
    для типа виджета, может игнорироваться/фолбэкаться (проверить).
18. `"exact text size"` по докам требует `"exact text" 1`; `"exact text"`/`font`
    масштабируются, SDF-шрифты мутнеют ниже ~10px.
19. `TextWidget` не имеет `GetText()` (есть у `EditBoxWidget`,
    `MultilineEditBoxWidget`, `PasswordEditBoxWidget`, `ButtonWidget`).
20. `OnClick` надёжно приходит от `ButtonWidget`; для остальных — mouse events;
    `OnChange` у `EditBoxWidget` имеет `finished=true` только по Enter.
21. `Unlink()` + зануление ссылки; `SetHandler`/`WidgetEventHandler` — один handler
    на виджет; обработчик не наследуется детьми (события идут вверх по дереву).
22. Производительность: 500+ виджетов — просадки; >4–6 уровней контейнеров — плохо;
    100+ элементов — пул/`Update()` батчем.
23. Алиасы: `text_halign`/`text_offset` (underscore) — валидны; `text_valign` — под
    вопросом; `"switch"` в кавычках и `switch` без — встречаются оба; `switch toggle`
    есть в Dabs, `normal`/`once` — в wiki/vanilla.

---

## 5. Идеи для линтера (сверх базовых правил)

- **Структурный парсер + AST** (отдельный модуль, не Enforce-парсер): узлы
  `LayoutFile/Widget/Attr/Block`, spans построчно → быстрые диагностики и будущие
  goto/hover по виджетам.
- **Автодополнение**: layout-классы, имена атрибутов (с учётом типа виджета),
  значения enum, имена стилей из `.styles`, имена классов для `scriptclass`,
  имена параметров `ScriptParamsClass` из `reference`-полей.
- **Go-to-definition / find-references**: `scriptclass` → класс; `style` → стиль в
  `.styles`; `image0 "set:S image:I"` → `.imageset`; `layout "{GUID}path"` → файл;
  `CreateWidgets` path → `.layout`; `FindAnyWidget` → виджет в layout.
- **Hover**: тип виджета (script class), сигнатура script-класса, определение стиля,
  размеры/позиция в человекочитаемом виде (proportional/pixel).
- **Quick fixes**: обернуть multi-word attr в кавычки; заменить `TextWidget` →
  `TextWidgetClass`; заменить `scriptclass` на ближайший класс; добавить
  `"exact text" 1`; заменить `vexactsize 64` → `0/1`.
- **Предупреждения-эвристики**: стиль не для того типа; `ScriptParamsClass` без
  scriptclass; дубликат `Name`; `FindAnyWidget` не найден; неиспользуемые
  `reference`-поля; `ScrollWidget` без `clipchildren`; очень глубокое дерево/много
  виджетов.
- **Workspace-связка**: prefix-map из `config.cpp` (уже есть в `workspace.rs`)
  использовать для резолва `CreateWidgets` и `layout`-путей; `.styles`/`.imageset`
  собирать из compiled dirs + dependencyRoots + vanilla `gui/looknfeel`.
- **Интеграция в LSP**: ассоциировать `.layout` (и `.styles`/`.imageset` при желании)
  с отдельным language-id/парсером, а не отправлять в Enforce-парсер; в
  `didOpen`/`didChange`/`didSave` выбирать валидатор по расширению; добавить
  `layout*` настройки (`lintLayout`, severity, пороги глубины/виджетов); поддержать
  `lsp_query.py diagnostics file.layout`; тестовые фикстуры из реальных layout
  (valid: vanilla/Expansion/Dabs/Terje/наши; broken: скобки, кавычки, класс, стиль,
  attrs).
- **Опционально `.styles`-валидация**: XML-wellformedness, дубликаты имён стилей,
  ссылки `ImageSet`/`Image` на существующие `.imageset`, `Widget Name` — известный
  script-класс виджета.

---

## 6. Что проверить эмпирически перед включением строгих правил

1. Поддерживает ли движок `//`-комментарии в `.layout` (или их просто терпит как
   неизвестные строки)?
2. Как ведёт себя `Name "..."` при наличии имени в header (переименовывает/заменяет?).
3. `style`: глобальный fallback или строгая привязка к типу виджета? Работает ли
   `PanelWidgetClass style Colorable` (botorama) и `UIDefaultPanel` на GridSpacer?
4. `halign top_ref` / `valign bottom` — игнорируются, трактуются как default, или
   алиасы? Нужно ли это warning-ить?
5. `vexactsize 64`, `Margin 2 0`, `text_valign`, `switch toggle`, `"exact text size"`
   без `"exact text"`: что реально делает движок (ошибка загрузки / игнор / работает)?
6. Обязателен ли `ScriptParamsClass` отдельным блоком (и можно ли его смешивать с
   детьми в одном `{}`)?
7. Механизм загрузки `.styles`/`.imageset`: подтверждена регистрация через
   `CfgMods.<Mod>.defs.widgetStyles.files[]` и `defs.imageSets.files[]` в
   `config.cpp`; уточнить порядок загрузки между модами (last wins?) и нужно ли
   подхватывать незарегистрированные файлы.
8. Точная семантика `layout`-шаблона (`EmbededWidgetClass`) и резолв `{GUID}path`.
9. Пути `font`/`image0`: проверять существование файлов или только формат (PBO/
   аддоны/vanilla кэш).
10. Насколько часто `FindAnyWidget`-строки реально совпадают с layout (оценить
    ложные срабатывания L041 на `dayz-devaliada`/`botorama`/Expansion).
