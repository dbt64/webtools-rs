# uTools 搜索匹配与排序算法逆向（webtools 实现参考）

> 目标：把 uTools 8.0.2 的「搜索候选匹配 + 排序」机制完整还原，作为 webtools 启动器搜索的实现蓝本。
>
> 证据基线：`D:\SystemDefault\Desktop\newUtools\analysis\decompiled\renderer\index.js`（主窗口渲染层 bundle，10249 行）。
> 行号均指向该文件的等价美化版本。标注 **实证** 表示可直接在源码中读到；**推测** 表示由常量与调用链推断。

---

## 1. 结论先行

uTools 的搜索不是"一个模糊匹配函数"，而是：

```
预处理：把每个命令展开成 6 条「匹配键」（labelCmds）
        base / py / py+ / pyfirst / pyfirst+ / enfirst
                    ↓
匹配：  6 个不同的位置打分函数，分别处理一种键
        同一命令命中多键时，只保留最高分
                    ↓
加权：  当前插件上下文的命令权重基准 ×2（2000/200 vs 1000/100）
                    ↓
排序：  weight 降序 → 最近使用置顶 → 追加 over 兜底命令 → 正则命令霸榜
```

**关键洞察**：所谓"驼峰匹配"不是编辑距离，而是**预生成英文首字母串**（`DeepSeek Harness` → `DSH`）后做前缀匹配。

---

## 2. 证据来源

| 位置 | 内容 |
|---|---|
| `renderer/index.js:347-359` | 主入口 `B(e, t, n)`，六个桶的分发逻辑 |
| `renderer/index.js:221-232` | `F(e,t,n,r)`，同命令取最高分 |
| `renderer/index.js:234-248` | `N()`，base 桶打分 |
| `renderer/index.js:250-258` | `_()`，pyfirst 桶 |
| `renderer/index.js:260-274` | `L()`，pyfirst+ 桶 |
| `renderer/index.js:276-284` | `R()`，enfirst 桶 |
| `renderer/index.js:286-294` | `M()`，py 桶（驼峰） |
| `renderer/index.js:296-319` | `z()`，py+ 桶（词边界） |
| `renderer/index.js:321-328` | `D()`，regex 桶（权重 9e8） |
| `renderer/index.js:338-345` | `A()`，over 兜底桶（权重 0） |
| `renderer/index.js:197-209` | `T()`，最近使用记录（最多 50 条） |
| `renderer/index.js:211-219` | `P()`，最近使用置顶 |
| `renderer/index.js:2754-2776` | 候选池按 `type` 分桶 |
| `main.constants.txt` L10640-10675 | cmd 对象结构：`labelCmds` / `over` / `regex` / `weight` / `fileType` 等 |

---

## 3. 六个候选桶

每个命令在主进程被预处理成多条 `labelCmds`，按 `type` 分到六个桶：

```js
case "base":       dropCmdSource.base.push(t); break;
case "py":         dropCmdSource.py.push(t); break;
case "py+":        dropCmdSource.pyplus.push(t); break;
case "pyfirst":    dropCmdSource.pyfirst.push(t); break;
case "pyfirst+":   dropCmdSource.pyfirstplus.push(t); break;
case "enfirst":    dropCmdSource.enfirst.push(t)
```

| 桶 | 含义 | 典型内容（label = `DeepSeek Harness`） |
|---|---|---|
| `base` | 原始 label | `DeepSeek Harness` |
| `pyfirst` | 拼音首字母串 | `dsh`（若为中文则 `fy` 之类） |
| `pyfirst+` | 拼音首字母 + 分隔 | `d-s-h` 或带边界信息 |
| `pyplus` | 全拼 + 分隔 | `deep-seek-harness` 的拼音形态 |
| `py` | 全拼连续串 | `deepseekharness` |
| `enfirst` | 英文首字母串 | `DSH` |

**推测**：`py*` 四个桶由主进程用拼音库生成；`enfirst` 由英文分词取首字母生成。`main.constants.txt` 里能读到 `labelCmds` 字段名，但生成代码在字节码深处。

---

## 4. 六个打分函数

所有函数签名统一为 `f(bucket, baseWeight, penaltyWeight, query, out)`：

- `baseWeight`（记作 `t`）：前缀命中的基准分
- `penaltyWeight`（记作 `n`）：非前缀命中的基准分
- 当前插件上下文：`t = 2000, n = 200`
- 全局：`t = 1000, n = 100`

### 4.1 `N()` — base 桶（精确子串）

```js
e.forEach(e => {
  const i = e.match.indexOf(r);           // 大小写敏感？否：r 已是小写，match 保留原文
  if (i >= 0) {
    let s;
    if (i === 0) s = t - e.match.length;
    else {
      s = n - i - e.match.length / n;
      const c = e.label.charCodeAt(i);
      if ((c > 64 && c < 91) || e.label[i - 1] === ' ') s += n;   // 大写开头或空格前
    }
    e.weight && (s += e.weight);
    F(a, e, s, i);
  }
})
```

### 4.2 `_()` — pyfirst 桶

```js
const i = e.match.indexOf(r);
if (i >= 0) {
  const s = i === 0 ? t - e.match.length : n - i;
  e.weight && (s += e.weight);
  F(a, e, s, i);
}
```

### 4.3 `L()` — pyfirst+ 桶

```js
const i = e.match.toLowerCase().indexOf(r);
if (i >= 0) {
  let s;
  if (i === 0) s = t - e.match.length;
  else {
    s = n - i;
    const c = e.match.charCodeAt(i - 1);
    if (!(c > 96 && c < 123)) s += n;      // 前一字符不是小写字母 → 词边界加分
  }
  e.weight && (s += e.weight);
  F(a, e, s, i);
}
```

### 4.4 `R()` — enfirst 桶

```js
const i = e.match.indexOf(r);
if (i >= 0) {
  const s = i === 0 ? t - e.match.length : n - i - e.label.length;
  e.weight && (s += e.weight);
  F(a, e, s, i);
}
```

### 4.5 `M()` — py 桶（驼峰匹配，核心）

```js
const i = e.match.toLowerCase().indexOf(r);
if (i >= 0 && e.match.charCodeAt(i) < 91) {        // ← 匹配起点必须是大写字母
  let s;
  if (i === 0) {
    s = (r.length === e.match.length || e.match.charCodeAt(r.length) < 91)
          ? t - e.label.length
          : t - e.match.length;
  } else {
    s = n - i;
    if (e.match.length === i + r.length || e.match.charCodeAt(i + r.length) < 91) s += n;
  }
  e.weight && (s += e.weight);
  F(a, e, s, i);
}
```

**判定条件**：`charCodeAt(i) < 91` → 该位置是 A–Z 的大写字母。这就是"驼峰起点"。

### 4.6 `z()` — py+ 桶（词边界匹配）

```js
const i = e.match.toLowerCase().indexOf(r);
if (i >= 0) {
  if (i > 0 && /[a-z]/.test(e.match[i])) return;     // ← 起点不能是小写
  let s;
  if (i === 0) {
    const c = e.match.charCodeAt(r.length);
    s = (c > 96 && c < 123) ? t - e.match.length : t - e.label.length;
  } else {
    s = n - i;
    const a = e.match.charCodeAt(i), b = e.match.charCodeAt(i + r.length - 1);
    if (a > 64 && a < 91 && b > 96 && b < 123) {     // 大写…小写 的词
      const next = e.match.charCodeAt(i + r.length);
      if (!(next > 96 && next < 123)) s += n;
      const prev = e.match.charCodeAt(i - 1);
      if (!(prev > 96 && prev < 123)) s += n;
    }
  }
  e.weight && (s += e.weight);
  F(a, e, s, i);
}
```

### 4.7 `D()` — regex 桶

```js
r.regex = e.match;
if (window.services.regexCmdTest(r)) F(n, e, 9e8, 0)   // 权重 9 亿，直接霸榜
```

### 4.8 `A()` — over 兜底桶

```js
if (e.minLength > input.length || e.maxLength < input.length) return;
if (e.exclude && regexCmdTest({ regex: e.exclude, payload: input })) return;
F(n, e, e.weight || 0, 0)      // 权重固定 0
```

---

## 5. 优先级与排序

### 5.1 主入口的完整流程

```js
function B(e, t, n) {
  const r = {};
  if (n.length > 80) {                       // 超长输入：只走正则 + 兜底
    D(e.regex, n, r); A(e.over, n, r);
    return Object.values(r);
  }

  const a = n.toLowerCase();
  t && t.base.length > 0 && N(t.base, 2000, 200, a, r);   // 当前插件
  N(e.base, 1000, 100, a, r);                             // 全局

  if (/[a-z]/.test(a)) {
    t && t.pyfirstplus.length > 0 && L(t.pyfirstplus, 2000, 200, a, r);
    L(e.pyfirstplus, 1000, 100, a, r);

    if (/[a-z]{2,}/.test(a)) {
      t && t.pyplus.length > 0 && z(t.pyplus, 2000, 200, a, r);
      z(e.pyplus, 1000, 100, a, r);
    }

    if (/^[a-z]+$/.test(a)) {
      if (a.length < 20) {
        t && t.pyfirst.length > 0 && _(t.pyfirst, 2000, 200, a, r);
        _(e.pyfirst, 1000, 100, a, r);
      }
      if (a.length > 1) {
        t && t.py.length > 0 && M(t.py, 2000, 200, a, r);
        M(e.py, 1000, 100, a, r);
      }
    }

    if (/^[a-z0-9]{2,}$/.test(a) && a.length < 10) {
      t && t.enfirst.length > 0 && R(t.enfirst, 2000, 200, a, r);
      R(e.enfirst, 1000, 100, a, r);
    }
  }

  let i = Object.values(r);
  if (i.length === 0) {                      // 一条都没匹配上
    D(e.regex, n, r); A(e.over, n, r);
    return Object.values(r);
  }

  i.sort((x, y) => y.weight - x.weight);     // 降序

  const l = {};
  A(e.over, n, l);
  const o = Object.values(l);
  return o.length > 0 ? i.concat(I(o)) : i;  // 有正常匹配时，兜底追加末尾
}
```

### 5.2 分数区间

| 匹配类型 | 分数范围 |
|---|---|
| regex 命中 | `9e8` |
| 前缀匹配（当前插件） | `~2000` |
| 前缀匹配（全局） | `~1000` |
| 非前缀 + 词边界（当前插件） | `~200–400` |
| 非前缀 + 词边界（全局） | `~100–200` |
| 非前缀无边界 | `~100–200`（当前插件）/ `~50–100`（全局） |
| over 兜底 | `0` |

**前缀与非前缀差一个数量级**——这是 uTools 排序"看起来聪明"的核心。

### 5.3 最近使用置顶

`T()` 记录最近 50 条（`localStorage.recentcmdlog`），`P()` 在渲染前把它们 `unshift` 到最前面，**不走权重**。

### 5.4 over 兜底命令

"翻译 / 文件搜索 / 插件市场 / 文本悬浮中转"这类命令标记为 `over: true`：

- 有正常匹配时，追加在结果末尾（权重 0）；
- 没有正常匹配时，单独返回。

---

## 6. 实测案例

输入 `dsh`，候选池包含 `DeepSeek Harness` / `Spreadsheet Compare 2013`。

| 候选 | 命中桶 | 计算 | 分数 |
|---|---|---|---|
| `DeepSeek Harness` | `enfirst`（match = `DSH`） | `i = 0` → `2000 - 3` | **1997** |
| `Spreadsheet Compare 2013` | `base` | `i = 5` → `200 - 5 - 3/200 ≈ 194.98` | **~195** |

结果：`DeepSeek Harness` 排第一，与 uTools 实际截图一致。

**注意**：`Spreadsheet` 里的 `dsh` 是连续子串（`spre|adsh|eet`），走 base 桶；`DeepSeek Harness` 是首字母，走 enfirst 桶。

---

## 7. webtools 现状差距

当前实现（`prototype/slint-launcher/src/search.rs:7-23`）：

```rust
pub fn search<'a>(entries: &'a [Entry], query: &str) -> Vec<&'a Entry> {
    let query = query.trim().to_lowercase();
    if query.is_empty() { return vec![]; }
    entries.iter()
        .filter(|entry| entry.name.to_lowercase().contains(&query)
            || entry.aliases.iter().any(|alias| alias.to_lowercase().contains(&query)))
        .take(8)
        .collect()
}
```

| 能力 | uTools | webtools 现状 |
|---|---|---|
| 精确子串 | ✅ base 桶 | ✅ `contains` |
| 前缀加权 | ✅ 2000 vs 200 | ❌ 无 |
| 驼峰匹配 | ✅ py 桶 + `M()` | ❌ 无 |
| 词边界匹配 | ✅ py+ 桶 + `z()` | ❌ 无 |
| 英文首字母 | ✅ enfirst 桶 + `R()` | ❌ 无 |
| 拼音 | ✅ 四个桶 | ❌ 无 |
| 当前插件加权 | ✅ ×2 | ❌ 无 |
| over 兜底 | ✅ 权重 0 追加 | ❌ 无 |
| regex 命令 | ✅ 权重 9e8 | ❌ 无 |
| 最近使用 | ✅ 50 条置顶 | ❌ 无（`app-search-memory.ts` 只有 24 行） |
| 排序 | ✅ weight 降序 | ❌ 保持原顺序 + `take(8)` |

---

## 8. 落地设计（Rust）

### 8.1 数据模型

```rust
/// 一条可搜索的命令
pub struct SearchEntry {
    pub plugin_id: String,
    pub feature_code: String,
    pub label: String,
    pub over: bool,              // 兜底命令（翻译/文件搜索类）
    pub regex: Option<String>,   // 正则命令
    pub min_length: Option<usize>,
    pub max_length: Option<usize>,
    pub base_weight: f64,        // 命令自带的额外权重（默认 0）
}

/// 预处理产物：一条匹配键
pub struct LabelCmd {
    pub kind: LabelKind,         // Base | Py | PyPlus | PyFirst | PyFirstPlus | EnFirst
    pub text: String,            // 预生成的匹配串
}

pub enum LabelKind { Base, Py, PyPlus, PyFirst, PyFirstPlus, EnFirst }

/// 六个桶
#[derive(Default)]
pub struct CmdSource {
    pub base: Vec<LabelCmd>,
    pub py: Vec<LabelCmd>,
    pub py_plus: Vec<LabelCmd>,
    pub py_first: Vec<LabelCmd>,
    pub py_first_plus: Vec<LabelCmd>,
    pub en_first: Vec<LabelCmd>,
    pub regex: Vec<SearchEntry>,
    pub over: Vec<SearchEntry>,
}
```

### 8.2 预处理

```rust
pub fn build_label_cmds(label: &str) -> Vec<LabelCmd> {
    let mut out = vec![LabelCmd { kind: LabelKind::Base, text: label.to_string() }];

    // 英文首字母：按大写字母 / 空格 / 连字符切词
    let words = split_words(label);                 // "DeepSeek Harness" → ["DeepSeek", "Harness"]
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    if initials.chars().count() > 1 {
        out.push(LabelCmd { kind: LabelKind::EnFirst, text: initials });
    }

    // 拼音（可选，需要 pinyin crate）
    if let Some(py) = pinyin_of(label) {
        out.push(LabelCmd { kind: LabelKind::Py, text: py.full });
        out.push(LabelCmd { kind: LabelKind::PyPlus, text: py.full_sep });
        out.push(LabelCmd { kind: LabelKind::PyFirst, text: py.initials });
        out.push(LabelCmd { kind: LabelKind::PyFirstPlus, text: py.initials_sep });
    }

    out
}
```

**切词规则**（与 uTools 的 `enfirst` 一致）：

1. 大写字母开头视为新词（`DeepSeek` → `Deep` / `Seek`）；
2. 空格、`-`、`_` 分隔；
3. 连续大写视为缩写（`PDF` 算一个词）。

### 8.3 打分

```rust
/// 返回 Option<f64>：None = 不匹配
fn score(kind: LabelKind, text: &str, label: &str, query: &str, base: f64, penalty: f64) -> Option<f64> {
    let t = text.to_lowercase();
    let q = query.to_lowercase();
    let i = t.find(&q)?;

    let mut s = match kind {
        LabelKind::Base => {
            if i == 0 { base - text.len() as f64 }
            else {
                let mut v = penalty - i as f64 - text.len() as f64 / penalty;
                let c = text.chars().nth(i).unwrap_or(' ');
                if c.is_ascii_uppercase() || (i > 0 && text.chars().nth(i - 1) == Some(' ')) {
                    v += penalty;
                }
                v
            }
        }
        LabelKind::PyFirst => {
            if i == 0 { base - text.len() as f64 } else { penalty - i as f64 }
        }
        LabelKind::PyFirstPlus => {
            if i == 0 { base - text.len() as f64 }
            else {
                let mut v = penalty - i as f64;
                if i > 0 && !text.chars().nth(i - 1).map_or(false, |c| c.is_ascii_lowercase()) {
                    v += penalty;
                }
                v
            }
        }
        LabelKind::EnFirst => {
            if i == 0 { base - text.len() as f64 }
            else { penalty - i as f64 - label.len() as f64 }
        }
        LabelKind::Py => {
            // 驼峰：起点必须大写
            if !text.chars().nth(i).map_or(false, |c| c.is_ascii_uppercase()) { return None; }
            if i == 0 {
                let end_ok = q.chars().count() == text.chars().count()
                    || text.chars().nth(q.chars().count()).map_or(false, |c| c.is_ascii_uppercase());
                if end_ok { base - label.len() as f64 } else { base - text.len() as f64 }
            } else {
                let mut v = penalty - i as f64;
                let next_ok = i + q.chars().count() == text.chars().count()
                    || text.chars().nth(i + q.chars().count()).map_or(false, |c| c.is_ascii_uppercase());
                if next_ok { v += penalty; }
                v
            }
        }
        LabelKind::PyPlus => {
            // 词边界：起点不能是小写
            if i > 0 && text.chars().nth(i).map_or(false, |c| c.is_ascii_lowercase()) { return None; }
            if i == 0 {
                let c = text.chars().nth(q.chars().count());
                match c {
                    Some(c) if c.is_ascii_lowercase() => base - text.len() as f64,
                    _ => base - label.len() as f64,
                }
            } else {
                let mut v = penalty - i as f64;
                let first = text.chars().nth(i);
                let last = text.chars().nth(i + q.chars().count() - 1);
                if first.map_or(false, |c| c.is_ascii_uppercase())
                    && last.map_or(false, |c| c.is_ascii_lowercase())
                {
                    let next_ok = !text.chars().nth(i + q.chars().count()).map_or(false, |c| c.is_ascii_lowercase());
                    let prev_ok = !text.chars().nth(i - 1).map_or(false, |c| c.is_ascii_lowercase());
                    if next_ok { v += penalty; }
                    if prev_ok { v += penalty; }
                }
                v
            }
        }
    };
    Some(s)
}
```

### 8.4 主搜索

```rust
pub fn search(source: &CmdSource, context: Option<&CmdSource>, raw: &str) -> Vec<Ranked> {
    let query = raw.trim().to_lowercase();
    let mut best: HashMap<String, Ranked> = HashMap::new();

    let mut take = |bucket: &[LabelCmd], kind: LabelKind, base: f64, penalty: f64| {
        for cmd in bucket {
            if let Some(s) = score(kind, &cmd.text, cmd.label(), &query, base, penalty) {
                best.entry(cmd.key())
                    .and_modify(|e| if s + cmd.weight > e.weight { *e = Ranked { cmd: cmd.clone(), weight: s + cmd.weight, index: 0 } })
                    .or_insert(Ranked { cmd: cmd.clone(), weight: s + cmd.weight, index: 0 });
            }
        }
    };

    if let Some(ctx) = context {
        take(&ctx.base, LabelKind::Base, 2000.0, 200.0);
        // ... 其余五个桶同理
    }
    take(&source.base, LabelKind::Base, 1000.0, 100.0);
    // ... 其余五个桶同理

    let mut out: Vec<Ranked> = best.into_values().collect();
    if out.is_empty() {
        // 走 regex + over
    }
    out.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(Ordering::Equal));
    out
}
```

### 8.5 排序与兜底

```rust
// 1) 权重降序
out.sort_by(|a, b| b.weight.partial_cmp(&a.weight).unwrap_or(Ordering::Equal));

// 2) 最近使用置顶（最多 50 条）
if let Some(recent) = recent_list() {
    out.sort_by_key(|r| recent.iter().position(|k| k == &r.key()).unwrap_or(usize::MAX));
}

// 3) 追加 over 兜底
let mut over = collect_over(source, &query);   // 权重 0
out.append(&mut over);
out
```

### 8.6 性能注意

- 预处理只在插件安装/更新时做一次，结果缓存在内存；
- 每次搜索只做 `6 × 候选数` 次 `find`，1000 条命令约 6000 次 `str::find`，Rust 下 < 1ms；
- `to_lowercase()` 对每条候选每次都调用会有分配开销，建议在预处理时**同时存小写版本**。

---

## 9. 分阶段实施

### 阶段 A：加权排序（无新依赖）

1. `Entry` 扩展为 `SearchEntry`（加 `over` / `regex` / `base_weight`）；
2. 实现 `enfirst` 预处理（英文首字母，零依赖）；
3. 实现 `N()` / `R()` / `M()` 三个打分函数；
4. 排序改为 weight 降序 + `take(N)`；
5. 保持现有 `contains` 作为兜底（没有 enfirst 的候选仍能匹配）。

**预期收益**：`dsh` 能把 `DeepSeek Harness` 排到 `Spreadsheet` 前面。这是用户截图里最直观的差距。

### 阶段 B：拼音四桶（需要 pinyin crate）

1. 引入 `pinyin` crate（或 `pinyin-pro` 的 Rust 移植）；
2. 预处理生成 `py` / `py+` / `pyfirst` / `pyfirst+`；
3. 实现 `_()` / `L()` / `z()` 三个打分函数；
4. 中文 label 支持拼音首字母搜索（`fy` → 翻译）。

### 阶段 C：上下文与兜底

1. 当前插件上下文的 `CmdSource`（2000/200 vs 1000/100）；
2. `over` 兜底命令（翻译/文件搜索类）；
3. `regex` 命令（权重 9e8）；
4. 最近使用记录（`recentcmdlog` 等价物，50 条）。

### 阶段 D：性能与缓存

1. 预生成小写匹配串，避免每次 `to_lowercase`；
2. 索引结构：按首字母分桶，减少无关比较；
3. 搜索结果缓存（同 query 不重复计算）。

---

## 10. 测试用例

```rust
#[test]
fn camel_initials_beat_substring() {
    let entries = vec![
        entry("DeepSeek Harness", "org.deepseek.harness"),
        entry("Spreadsheet Compare 2013", "com.microsoft.spreadsheet"),
    ];
    let result = search(&source_of(&entries), None, "dsh");
    assert_eq!(result[0].label, "DeepSeek Harness");
    assert_eq!(result[1].label, "Spreadsheet Compare 2013");
}

#[test]
fn prefix_beats_infix() {
    let entries = vec![entry("Search Files", "a"), entry("File Search", "b")];
    let result = search(&source_of(&entries), None, "sear");
    assert_eq!(result[0].label, "Search Files");   // 前缀 2000-len vs 非前缀 200-i
}

#[test]
fn current_plugin_wins_ties() {
    let all = vec![entry("Translate", "global")];
    let ctx = vec![entry("Translate", "current")];
    let result = search(&source_of(&all), Some(&source_of(&ctx)), "trans");
    assert_eq!(result[0].plugin_id, "current");     // 2000 vs 1000
}

#[test]
fn over_commands_always_appear_last() {
    let entries = vec![entry("DeepSeek Harness", "a"), over_entry("翻译", "b")];
    let result = search(&source_of(&entries), None, "dsh");
    assert_eq!(result.last().unwrap().label, "翻译");
}

#[test]
fn long_query_skips_fuzzy() {
    let q = "a".repeat(81);
    let result = search(&source_of(&[]), None, &q);
    assert!(result.is_empty());                     // 只走 regex/over
}
```

---

## 11. 需要注意的点

1. **`M()` 要求起点大写**：如果候选 label 全是小写（如 `search files`），`py` 桶永远不会命中——这是设计如此，靠 `base` 和 `enfirst` 兜底。
2. **`R()` 的 `- label.length`**：enfirst 桶非前缀匹配会扣 `label.length`，导致长 label 的首字母匹配分数偏负。误判风险低，保留原样即可。
3. **`N()` 的 `match.length / n`**：这是浮点除法，uTools 用 JS number。Rust 里用 `f64` 保持一致，不要改成整数除法。
4. **over 命令的 `weight` 可以为负**：`A()` 里 `e.weight || 0`，如果命令自带负权重，它仍会排在最后。不要把它当 bug 修。
5. **`recentcmdlog` 只有 50 条**：超出后旧记录被 `splice(50)` 丢弃。不要无限增长。
6. **中文 label 的 `base` 匹配**：`to_lowercase` 对中文无影响，但 `match.length` 用字节数还是字符数会影响分数。uTools 用 JS 的 `string.length`（UTF-16 码元），Rust 里建议用 `chars().count()`，并在文档里注明差异。

---

## 12. 附：证据原文

`renderer/index.js:347-359`（主入口）：

```js
function B(e, t, n) {
    const r = {};
    if (n.length > 80) return D(e.regex, n, r), A(e.over, n, r), Object.values(r);
    const a = n.toLowerCase();
    t && t.base.length > 0 && N(t.base, 2e3, 200, a, r), N(e.base, 1e3, 100, a, r);
    /[a-z]/.test(a) && (t && t.pyfirstplus.length > 0 && L(t.pyfirstplus, 2e3, 200, a, r),
        L(e.pyfirstplus, 1e3, 100, a, r),
        /[a-z]{2,}/.test(a) && (t && t.pyplus.length > 0 && z(t.pyplus, 2e3, 200, a, r),
            z(e.pyplus, 1e3, 100, a, r)),
        /^[a-z]+$/.test(a) && (a.length < 20 && (t && t.pyfirst.length > 0 && _(t.pyfirst, 2e3, 200, a, r),
                _(e.pyfirst, 1e3, 100, a, r)),
            a.length > 1 && (t && t.py.length > 0 && M(t.py, 2e3, 200, a, r),
                M(e.py, 1e3, 100, a, r))),
        /^[a-z0-9]{2,}$/.test(a) && a.length < 10 && (t && t.enfirst.length > 0 && R(t.enfirst, 2e3, 200, a, r),
            R(e.enfirst, 1e3, 100, a, r)));
    let i = Object.values(r);
    if (0 === i.length) return D(e.regex, n, r), A(e.over, n, r), Object.values(r);
    i = i.sort((e, t) => t.weight - e.weight);
    const l = {};
    A(e.over, n, l);
    const o = Object.values(l);
    return o.length > 0 ? i.concat(I(o)) : i
}
```
