<p align="center">
  <picture>
    <img src="assets/icon.svg" width="128" height="128" alt="wheelsdown icon: landing gear down above a runway where two Git branch lines converge">
  </picture>
</p>

<h1 align="center">wheelsdown</h1>

<p align="center"><strong>面向 Git 的本地化、无需账号的落地队列。</strong><br>
智能体和人在各自并行的工作树中开发；wheelsdown 逐个将他们的分支落地到 <code>main</code>，并在最终结果上运行检查。</p>

<p align="center">MIT 许可 · Rust · v0.1 仅支持 Linux</p>

```sh
wheelsdown land my-feature
```

[English](README.md) · [Español](README.es.md) · **中文**

> 本文译自 [README.md](README.md)。如有出入，以英文版为准。

## 为什么需要它

多个并行的智能体（或人）各自完成一个分支，都想立刻把它放到 `main` 上。没有关卡时会出现：

- **`main` 被破坏。** 每个分支都通过了自己的检查，但没有人检查合并后的结果。
- **推送竞争。** 两个会话同时 fetch、合并并推送；一方的推送被拒绝，或者重试时落地了一份从未被检查过的内容。
- **工作树堆积。** 已完成的工作树越积越多，而手动清理又有可能误删尚未交付的工作。

wheelsdown 在你的本机上让落地操作串行执行，不需要服务器、代码托管平台的功能或账号。它提取自某个私有智能体框架的 lander，后者已连续数周每天落地代码。

## 工作原理

```
 wheelsdown land <branch>
        |
        v
  queue (FIFO)        the branch is pinned to a full commit id at admission
        |
        v
  scratch merge       remote target tip + your commit, in a private worktree
        |
        v
  checks              the commands from wheelsdown.toml on the target,
        |             run on that exact candidate
        v
  fast-forward        local target moves only if checks passed and it is
        |             still where the merge started
        v
  push                explicit commit id, never forced
        |
        v
  proof               ask the remote that the commit really arrived
        |
        v
  cleanup             retire worktree + local branch + remote branch,
                      only when provably safe
```

每一步都会记录在工单（ticket）的日志中。崩溃之后，下一次 `land`、`wait`、`resume` 或 `cleanup` 会先观察 Git 中实际包含的内容，再继续往下执行（`status` 不会推进工单，但可能创建或收紧私有状态目录的权限）。详情见 [docs/how-it-works.md](docs/how-it-works.md)（英文）。

## 安装

### 发布版二进制（推荐）

Linux，x86_64 或 aarch64。脚本会下载固定版本的发布包，校验其 SHA-256（校验和来自同一个发布版本，因此它只能发现下载损坏，无法发现发布版本被篡改），并安装到 `~/.local/bin`：

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://raw.githubusercontent.com/Heeervas/wheelsdown/v0.1.4/install.sh | sh
```

如果想先阅读脚本，请下载并检查 `install.sh`，再运行 `sh install.sh`。

- `WHEELSDOWN_VERSION=0.1.4` 用于选择发布版本；`WHEELSDOWN_INSTALL_DIR` 用于更改安装目录。
- `--wt-land` 还会创建供 Worktrunk 使用的 `wt-land` 链接（见下文）。
- 校验和不匹配或平台不受支持时，脚本会拒绝安装。每个[发布版本](https://github.com/Heeervas/wheelsdown/releases)都提供 `wheelsdown-<target>.tar.gz` 和对应的 `.sha256` 文件。自 v0.1.1 起，每个压缩包还附带 GitHub 构建来源证明（attestation）；可用 `gh attestation verify wheelsdown-<target>.tar.gz -R Heeervas/wheelsdown` 校验已下载的压缩包（安装脚本只校验校验和）。

### 从源码安装

```sh
cargo install --locked --git https://github.com/Heeervas/wheelsdown --tag v0.1.4
```

### 推荐搭配：Worktrunk（固定为 v0.83.0）

[Worktrunk](https://github.com/max-sixty/worktrunk)（`wt`）用于创建、切换和列出工作树。wheelsdown 既不依赖它，也不会安装它，但推荐用它来管理 wheelsdown 所落地的工作树。

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/max-sixty/worktrunk/releases/download/v0.83.0/worktrunk-installer.sh | sh
# or
cargo install --locked --version '=0.83.0' worktrunk
```

为什么要固定版本：Worktrunk 尚未发布 1.0，并明确说明 CLI 和配置可能出现破坏性变更。`wt land` 所依赖的自定义子命令功能也仍是实验性的。wheelsdown 的集成正是针对 v0.83.0 编写的。

在二进制文件旁放置一个 `wt-land` 链接（`install.sh --wt-land`，或 `ln -s wheelsdown ~/.local/bin/wt-land`）后，`wt land` 会运行 `wheelsdown land`。以 `wt-land` 之名调用的二进制，行为与 `wheelsdown land` 完全相同。

## 快速上手

在你想要保护的仓库中：

```sh
wheelsdown init            # writes a commented wheelsdown.toml (suggests npm / cargo / make)
$EDITOR wheelsdown.toml    # set the real check command(s)
git add wheelsdown.toml
git commit -m "Add wheelsdown config"
```

检查命令读取的是目标分支上已提交的 `wheelsdown.toml`。请直接在 `main` 上提交它，或者通过分支用 `wheelsdown land <branch> --bootstrap` 落地这份首个配置（一次性信任候选分支自带的文件）。

之后在工作树中开发，并在主工作树中执行落地。配合 [Worktrunk](#推荐搭配worktrunk固定为-v0830) 及其 shell 集成（`wt config shell install`）：

```sh
wt switch --create feature       # new branch and worktree, and cd into it
# ... work, commit ...
wt switch ^                      # back to the main worktree
wt land feature                  # same as `wheelsdown land feature`
```

使用原生 Git：

```sh
git worktree add ../feature -b feature
cd ../feature
# ... work, commit ...
cd -                             # back to the main worktree
wheelsdown land feature
```

成功后，目标分支会包含你的工作；如果配置了远程仓库，远程仓库也会包含；当清理判定安全时，工作树和相关分支会被移除。请在工作树之外执行落地：如果某个 shell 仍停留在该工作树内（例如不带分支参数运行 `wheelsdown land`），就会被视为正在使用它，此时落地仍会完成，但工作树和分支会被保留。离开之后运行 `wheelsdown cleanup <id>`，或者传入 `--keep` 以便继续在其中工作。

如果只想获取证据而不落地任何内容（会运行检查，或复用匹配的已通过结果）：

```sh
wheelsdown land feature --check
```

之后对同一分支、同一提交和同一说明再次执行 `land` 时，如果目标分支、远程仓库和输入均未变化，可以复用那次通过的结果。复用从不作保证：需要重试才通过（不稳定）的结果、缺失的回执（receipt），或者发生变化、无法观测的输入，都会让检查重新运行（[详情](docs/how-it-works.md#receipts-keying-and-reuse)）。

## 在智能体框架中使用

任何能运行 shell 命令的智能体都可以使用 wheelsdown。

1. **技能（skill）。** `wheelsdown skill` 会打印一份与具体框架无关的 Agent Skill（同样位于 [`skills/wheelsdown/SKILL.md`](skills/wheelsdown/SKILL.md)）。把它保存到你的框架读取技能的位置，或者粘贴到其项目说明中：

   ```sh
   mkdir -p ~/.claude/skills/wheelsdown && wheelsdown skill > ~/.claude/skills/wheelsdown/SKILL.md
   ```
2. **机器可读的结果。** `--json` 在 stdout 上输出一个 JSON 对象（进度信息输出到 stderr）；[退出码](#退出码)说明下一步该做什么。使用 `--json` 时，用法错误同样以 JSON 输出（`error`、`fix`，退出码 `2`）。

智能体的行为：

- **shell 超时不会中止落地。** 命令会先把工单 id 和 `wheelsdown wait <id>` 打印到 stderr；如果框架强行终止了该调用，运行这条命令即可重新接上。`--wait-timeout SECS` 和 `--no-wait` 会有意地脱离观察（退出码 `3`）。
- **`--keep`**：当智能体仍在使用该工作树时使用；之后再运行 `wheelsdown cleanup <id>`。
- **`--check`** 在不触碰目标分支的前提下，针对确切的候选提交给出评审所需的证据。
- **可选的守卫。** `wheelsdown guard install` 会添加一个 pre-push 钩子，除非设置 `WHEELSDOWN_PUSH=1`，否则拒绝直接推送到目标分支。它守护的是安装时设定的目标分支（修改 `target` 后依次运行 `guard uninstall`、`guard install`，再运行 `guard status`；名称只能由字母、数字、`.`、`_`、`/`、`-` 组成），遵循 `core.hooksPath`，并且绝不会覆盖或移除不是它自己写入的钩子。

## 命令参考

| 命令 | 作用 |
|---|---|
| `wheelsdown land [<branch>]` | 将分支加入队列并落地。不带分支时，使用当前分支。 |
| `wheelsdown wait <id>` | 接入某个工单并打印其结果。 |
| `wheelsdown resume <id>` | 继续一个已在本地落地但尚未交付（退出码 `4`）或正在等待 resume 的工单。会先回读远程仓库，因此已被接受的推送绝不会重复。 |
| `wheelsdown cleanup <id>` | 基于已记录并验证过的落地结果，继续执行清理。不接受裸分支名。 |
| `wheelsdown status` | 队列、持锁者和最近的结果。 |
| `wheelsdown init` | 写入带注释的 `wheelsdown.toml` 模板。 |
| `wheelsdown guard install\|uninstall\|status` | 管理需主动启用的 pre-push 钩子。 |
| `wheelsdown skill` | 打印内嵌的智能体技能。 |

`land` 的选项：

| 选项 | 含义 |
|---|---|
| `--check` | 在候选提交上运行检查，或复用匹配的已通过结果，并报告；不移动目标分支。 |
| `--keep` | 完成落地，但保留工作树、本地分支和远程分支。 |
| `--push-branch <name>` | 照常推进本地目标分支，但把落地提交推送到远程的这个分支（默认：目标分支）。不能与 `--check` 同用。 |
| `--note <text>` | 存储在工单上，并用于合并提交信息（`Merge <branch>: <note>`）。 |
| `--expect-tip <sha>` | 除非该分支当前指向此提交，否则拒绝准入。 |
| `--bootstrap` | 当目标分支没有 `wheelsdown.toml` 时，使用候选分支自带的 `wheelsdown.toml`。 |
| `--wait-timeout <secs>` | 经过这么长时间后停止观察（退出码 `3`）；落地继续进行。 |
| `--no-wait` | 准入并打印工单 id 后立即返回（退出码 `3`）。 |
| `--json` | 在 stdout 上输出一个 JSON 对象；进度输出到 stderr。 |

`wait`、`resume` 和 `cleanup` 接受 `--json`、`--wait-timeout <secs>` 和 `--no-wait`。`status` 接受 `--json` 和 `--limit <N>`（默认 10）。

重复运行相同的 `land`（分支、提交、目标分支、远程仓库、模式、`--keep`、说明和 `--bootstrap` 均相同）时，会接入已有的待处理工单，而不是创建重复的排队项。

`target`、`remote` 和 `env.pass` 的名称在提交时，从主工作树 `HEAD` 上的 `wheelsdown.toml` 读取；如果目标分支上的那份配置指向不同的目标分支或远程仓库，worker 会拒绝该工单。需要尚未捕获的 `env.pass` 名称的工单，会等待 `wheelsdown resume <id>`，由它从你的 shell 中捕获这些值。远程仓库必须恰好有一个推送 URL（[详情](docs/how-it-works.md#target-move-and-push)）。

## `wheelsdown.toml`

提交在目标分支的仓库根目录下。只有 `[[checks]]` 是必需的。

| 键 | 默认值 | 含义 |
|---|---|---|
| `target` | `main` | 接收落地的分支。 |
| `remote` | 无 | 用于拉取和推送的远程仓库。未设置时，落地仅发生在本地。 |
| `[[checks]]` `name`、`command` | 必填 | 一个具名的 shell 命令，在临时工作树中通过 `sh -c` 运行。至少需要一个检查。 |
| `[[checks]]` `timeout` | `1800` | 超过多少秒后终止该检查的进程组（先发 TERM，10 秒后发 KILL）。 |
| `[[checks]]` `retries` | `0` | `0` 或 `1`。需要靠重试才通过的结果属于不稳定结果，绝不复用。 |
| `[receipts] inputs` | `[]` | 额外的文件或目录，其状态决定已存储的结果能否复用（文件看内容；目录则看每个条目的路径、大小、mtime 和 mode）。允许使用 `~`。 |
| `[checkout] links` | `[]` | 相对路径（不得含 `..`），会从你的主工作树以符号链接的方式挂到临时工作树中（例如 `node_modules`）；它们同时算作回执输入。如果候选提交在某个链接所在位置或其路径途中自带文件或符号链接，则会被拒绝。 |
| `[git] network_timeout` | `300` | 超过多少秒后，fetch、push 或 ls-remote 被视为失败。 |
| `[env] pass` | `[]` | 额外传递给检查的环境变量名。 |
| `[cleanup] allow_ignored` | `[]` | 不会阻止移除工作树的被忽略路径。 |

检查运行在受限的环境中：`PATH`、`HOME`、`USER`、`LOGNAME`、`SHELL`、`LANG`、`LC_ALL`、`TERM`、`TMPDIR`、`XDG_*`、`env.pass` 中的名称，以及五个固定的 `WHEELSDOWN_*` 变量（`BASE`、`INTEGRATION_BASE`、`TIP`、`CANDIDATE`、`TARGET`；[含义](docs/how-it-works.md#checks-and-their-environment)）。其他任何内容都不会泄漏进去。

### 示例：Node 项目

```toml
target = "main"
remote = "origin"

[[checks]]
name = "typecheck"
command = "npm run typecheck"

[[checks]]
name = "test"
command = "npm test"
timeout = 900

[checkout]
links = ["node_modules"]
```

### 示例：Rust 项目

```toml
target = "main"
remote = "origin"

[[checks]]
name = "fmt"
command = "cargo fmt --check"

[[checks]]
name = "clippy"
command = "cargo clippy --all-targets --locked -- -D warnings"

[[checks]]
name = "test"
command = "cargo test --locked"
timeout = 1200

[receipts]
inputs = ["rust-toolchain.toml"]
```

## 退出码

| 退出码 | 含义 |
|---|---|
| `0` | 已落地（使用 `--check` 时，表示检查通过）。 |
| `1` | 被拒绝：冲突、检查失败，或本地与远程的目标分支已经分叉。 |
| `2` | 用法、配置或本地错误。输出中包含一条 `fix`。 |
| `3` | 待处理：要么观察者已脱离而工单处于排队或运行中，要么工单停放等待 `resume` 而没有任何进程在运行。请运行结果中的 `again` 命令：`wheelsdown wait <id>` 或 `wheelsdown resume <id>`。 |
| `4` | 已在本地落地，但交付未得到证明（推送待处理或未确认）。请使用 `wheelsdown resume <id>`。 |

失败结果会给出失败的检查、其退出码、输出的最后 40 行、日志路径，以及在保留的候选提交（`refs/wheelsdown/candidates/<id>`；保留最近 20 个）上的复现方法。该复现方法不会重建 `checkout.links` 或 `env.pass`；请手动补上。

## 安全保证

详见 [docs/how-it-works.md](docs/how-it-works.md)（英文）的说明。

- **固定的输入。** 分支在准入时被固定为一个完整的提交 id；之后新增的提交不会改变落地的内容。
- **检查命令被固定。** 命令来自目标分支基准提交上的 `wheelsdown.toml`，而不是候选分支。没有该文件时，除非使用 `--bootstrap`，否则落地会被拒绝。分支只能通过落地一个提交，或通过 `--bootstrap` 一次性地更改这些命令。但分支仍然控制这些命令实际运行什么：它可以重新定义 `npm test`，或修改测试和构建脚本，从而削弱某项检查所验证的内容。固定配置能阻止分支跳过或替换这些命令，但不能阻止它在命令中运行自己的代码。
- **没有过期的绿灯。** 检查前后，临时工作树必须与候选提交完全一致，且各输入的状态不得变化（见文档中关于回执的部分）；出现偏差时只会重新检查一次，若偏差依然存在则拒绝。检查所写入的未跟踪文件和被忽略文件不在检查范围内（[详情](docs/how-it-works.md#checks-and-their-environment)）。
- **目标分支的比较并交换（compare-and-swap）。** 目标分支只会移动到经过检查的候选提交，并且仅当本地目标分支仍停留在合并开始时的位置（这可能与所用的远程基准不同）。否则 wheelsdown 会重新集成，总共尝试 3 次（[详情](docs/how-it-works.md#target-move-and-push)）。
- **分支工作树不会被触碰。** 合并和检查都在一个私有工作树 `.worktrees/wheelsdown` 中进行。检出了目标分支的那个工作树通过 `git merge --ff-only` 更新；各分支工作树在清理之前不会被触碰。
- **绝不强制推送。** 推送时指明具体提交，且不使用强制。唯一的强制操作，是带租约保护的、对已落地远程分支的删除。
- **交付证明。** 推送之后，wheelsdown 会向远程仓库的推送 URL 查询。没有证明时，结果为退出码 `4`，且不会清理任何内容。
- **推送重试时使用相同的检查。** 只有当远程的目标分支移动到了一个本次落地所没有的提交时，wheelsdown 才会合并一次并重试。如果远程的检查策略（`[[checks]]`、`env.pass`、`checkout.links`、`receipts.inputs`）有所不同，则不会运行任何内容，结果为退出码 `4`；请先审阅变更后的策略，再运行 `wheelsdown resume <id>`，它会运行新的检查。对其他键（例如超时或 `[cleanup]`）的修改不会阻止它（[详情](docs/how-it-works.md#push-retry-and-a-changed-config)）。
- **有防护的清理。** 工作树、本地分支和远程分支，只有在三者均可证明安全（包括工单中记录的目标所对应的本地分支仍然存在并包含已落地的提交）时才会全部移除，否则全部保留。移除是一系列 Git 步骤，不是原子操作。结果会逐项列出每个资源的状态：`removed`、`kept` 或 `absent`，并附上原因（[资格条件](docs/how-it-works.md#cleanup-eligibility)）。
- **依据 Git 恢复，而非依据标签。** 如果目标分支或远程仓库已经包含候选提交，则该步骤视为已完成。仅检查（check-only）的工单绝不会进入写入恢复。
- **脱离终端的 worker。** 终止 CLI 不会中止落地。Git 运行时禁用终端提示；fetch、push 和 ls-remote 都有网络超时。
- **私有状态。** 状态目录权限为 `0700`，文件权限为 `0600`。4 个及以上字节的 `env.pass` 值显示为 `***`（更短的不会被遮盖）。wheelsdown 不会打印或存储 URL 中的凭据，但 Git 本身会把远程 URL 中的内嵌凭据放到其 `git remote-http(s)` 辅助进程的命令行上，无论 wheelsdown 怎么做；其他本地用户能否看到取决于操作系统的进程可见性设置（例如挂载了 `hidepid` 的 Linux `/proc`）：请使用凭据助手。`--note` 文本和原始检查日志按原样保留，因此请勿在其中放入机密信息。

## 已知限制

- **v0.1 仅支持 Linux。** 它依赖 `flock` 和 `/proc`；其他平台不受支持。
- **检查所启动的守护进程会占住队列。** 如果某个检查启动了脱离其进程组的进程（例如通过 `setsid`），在该进程退出之前，队列会一直被阻塞；`wheelsdown status` 会显示其 PID（`--json` 还会显示每个工单的 `worker_pid`）。没有按时长回收的机制。wheelsdown 自身的 fetch、push 和 ls-remote 不会把锁传递下去，因此凭据缓存和 ssh 控制主进程不会有问题。
- **该锁串行化的是 wheelsdown，而不是 Git。** 在目标分支上手动执行 `git merge`、`git push` 或 `git reset` 不会被阻止。比较并交换能发现许多冲突；请使用 `wheelsdown guard install`，并自觉遵守流程。
- **检查会以你的权限运行你的命令以及候选分支的代码。** 检查会执行候选分支的脚本、测试和构建文件。环境是受限的，但不是沙箱。只落地那些你愿意亲自运行其代码的分支；评审 `wheelsdown.toml` 的变更时要像评审代码一样。wheelsdown 还会运行你的 `git`，包括钩子和凭据助手。
- **没有签名评审，也没有托管服务。** wheelsdown 证明的是检查在某个候选提交上通过了，而不是有人批准了它。
- **v0.1 已知的边界情况。**
  - 如果某个相对推送路径（例如 `../origin.git`）同时被另一个远程仓库使用，则不会被识别为同一个端点。
  - 如果崩溃发生在清理的各项移除操作之间，并且在重试之前，同一分支又在同一路径上以相同的 HEAD 被重新创建，清理会把它当作已记录在日志中的那个工作树。
  - 如果某个工单因为 `env.pass` 新增了一个名称而等待 resume，之后这一变更又被还原，`resume` 仍然会索要该值。随便设置一个值即可。
  - 原始检查日志会保留检查打印的所有内容（私有，`0600`）。
- **v0.1 不包含：** 带二分定位的批处理、提交后的“绿色”引用或 train、基于测试影响的选择，以及 `.worktrees/wheelsdown` 之外的临时目录位置。

## 对比

截至 2026 年 11 月。基于各项目当时的公开文档，而非实际运行它们；“not established”表示我们没有在文档中找到相关说明，并不表示它不具备。细节很可能会变化。

| 项目 | 它是什么 | 更强的地方 | wheelsdown 的不同之处 |
|---|---|---|---|
| [mergetrain](https://github.com/yongjip/mergetrain)（Python，MIT） | 面向在工作树中并行工作的 LLM 智能体的本地合并队列。 | 最接近的同类，领先于 v0.1：批处理和有序模式、SQLite 队列、`reconcile`、需主动启用的验证复用、人工推送批准、按路径划分的关卡、多仓库 hub。 | 单个静态二进制；检查固定使用目标分支上已提交的配置；以提交 id 固定的工单；复用时还原确切检查过的提交；有防护的清理。 |
| [claude-code-merge-queue](https://github.com/funador/claude-code-merge-queue)（TypeScript，MIT） | 面向 Claude Code 智能体的本地合并队列。 | 上手体验：`npx` 初始化、带编号通道的工作树钩子、pre-push 守卫。 | 与具体框架无关；检查的是临时合并结果，而不是 rebase；有推送证明和回执。 |
| GitHub 和 GitLab 合并队列、Mergify、bors | 代码托管平台或服务提供的合并队列。 | 批处理、推测性候选、团队权限、必需的评审。 | 不需要代码托管平台、账号或 CI 服务；检查在本地运行。 |
| Ataraxy `land` | 托管的落地服务。 | 逐分支的结论、定位问题提交、一条命令即可复现；远程 microVM 运行器。 | 本地化且无需账号；没有单独的托管服务（推送会发往你自己的远程仓库）。 |
| [Worktrunk](https://github.com/max-sixty/worktrunk) `wt merge` | 带本地合并功能的工作树管理器。 | 创建、切换、列出工作树，钩子，打磨精良的使用体验。 | 增加了队列、推送和证明；两者互补（`wt land`）。 |
| Gas Town Refinery | 多智能体工作区内的合并队列。 | README 描述了批量合并和二分定位；它的设计影响了我们（SHA 固定、清理前先证明）。我们无法确认其二分定位是否已接入生产路径。 | 独立运行，不隶属于某个编排器。 |

坦率的总结：如果你现在就需要批处理，请看 mergetrain。如果你只使用 Claude Code 并想要最快的上手速度，请看 claude-code-merge-queue。wheelsdown 的目标是做一个小巧、严格、与框架无关的单一二进制，其落地和清理产生的效果都可以通过 Git 加以证明。

## 常见问题

**需要 GitHub 吗？** 不需要。任何接受普通 `git push` 的远程仓库都可以，包括磁盘上的裸仓库。未设置 `remote` 时，落地仅发生在本地。

**为什么我的工作树被保留了？** `wheelsdown status --json` 和结果中会给出每个资源的原因：`--keep`、未跟踪或被忽略的文件、提交工单之后又移动了的分支，或者有进程正在使用该目录（通常是你运行 `land` 的那个 shell）。解决之后，运行 `wheelsdown cleanup <id>`。

**状态存放在哪里？** 位于 `<git-common-dir>/wheelsdown/`（工单、日志、回执）和 `refs/wheelsdown/`（最近 20 个候选提交、最新 50 个回执）中。请勿手动删除。

## 参与贡献

目录结构、关卡和安全规则见 [AGENTS.md](AGENTS.md)，发布说明见 [CHANGELOG.md](CHANGELOG.md)。请用 wheelsdown 来落地 wheelsdown。

## 许可证

[MIT](LICENSE)
