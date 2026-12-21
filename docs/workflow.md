# How Deskweave gets built

Four parties, one shared place (GitHub), and a loop that repeats for every milestone.

## Who does what

```mermaid
flowchart LR
    You(["👤 You<br/>owner"])
    Arch(["🧠 Claude<br/>architect + reviewer"])
    Agent(["🛠️ Antigravity cloud agent<br/>Gemini Helium High"])
    CI(["⚙️ GitHub Actions<br/>CI checks"])
    GH[("📦 GitHub<br/>henildevs/deskweave")]

    You -- "decisions, priorities,<br/>hands-on tests" --> Arch
    Arch -- "plans + issues<br/>(as henildevs)" --> GH
    Arch -- "starts each task<br/>(agy CLI)" --> Agent
    Agent -- "code, tests, PR<br/>(as henildevs)" --> GH
    GH -- "every push" --> CI
    CI -- "pass / fail + budgets" --> GH
    GH -- "PR ready" --> Arch
    Arch -- "review, fixes, merge<br/>(as henilptel)" --> GH
```

| Who | Does | Never does |
|---|---|---|
| **You** | Decide priorities, answer questions only you can answer, test on real devices | Paste prompts or babysit the loop |
| **Claude** | Research, decide everything technical, write plans, start the agent, review, fix review findings, merge | Write the feature code itself |
| **Antigravity agent** | Implement a plan exactly, write and port tests, get CI green, open the PR | Make design decisions, merge, touch `main` |
| **GitHub Actions** | Build, lint, test, measure, and talk to real KDE Connect | Let anything into `main` that fails |

## One milestone, start to finish

```mermaid
flowchart TD
    A["1 · Research<br/>TwinDesk + KDE Connect sources"] --> B["2 · Write plan<br/>docs/plan/NN-*.md"]
    B --> C["3 · Open issue #N"]
    C --> D{"Quota left?<br/>agy usage"}
    D -- "no" --> W["Wait for reset<br/>then resume"] --> D
    D -- "yes" --> E["4 · Start cloud agent<br/>Helium High"]
    E --> F["5 · Agent codes + tests<br/>draft PR"]
    F --> G{"6 · CI green?"}
    G -- "no" --> F
    G -- "yes" --> H["7 · Agent marks PR ready"]
    H --> I["8 · Watcher wakes Claude"]
    I --> J["9 · Review"]
    J --> K{"Problems?"}
    K -- "small" --> L["Claude fixes on the branch<br/>as henilptel"] --> G
    K -- "big" --> M["Claude sends the agent<br/>exact instructions"] --> F
    K -- "none" --> N["10 · Approve + squash-merge"]
    N --> O["11 · Lessons into plans"] --> A
```

## What a review checks

```mermaid
flowchart LR
    R1["🚦 Gates<br/>all checks green<br/>files = plan<br/>exact versions"] --> R2["🔍 Read every line<br/>security first"]
    R2 --> R3["🧪 Break it on purpose<br/>each test must catch<br/>its own bug"]
    R3 --> R4["📏 Numbers<br/>memory, CPU,<br/>threads, size"]
    R4 --> R5["📋 Paperwork<br/>TwinDesk test mapping<br/>agent questions answered"]
    R5 --> R6(["✅ Merge"])
```

The "break it on purpose" step is what proves tests are real. In plan 02, removing the TLS
signature check made exactly the two stolen-certificate tests fail, removing pinning made exactly
the changed-certificate test fail, and accepting unpaired packets made exactly the
unpaired-ping test fail.

## The watcher (how nothing waits on a human)

```mermaid
stateDiagram-v2
    [*] --> Watching: agent started
    Watching --> Watching: every 5 min, nothing new
    Watching --> Review: PR marked ready
    Watching --> Resume: agent session ended early
    Watching --> Sleep: quota used up
    Watching --> Check: 6 h passed
    Sleep --> Resume: quota resets
    Resume --> Watching: same cloud conversation continues
    Check --> Watching
    Review --> [*]: merged, next plan starts
```

## What CI runs on every pull request

```mermaid
flowchart LR
    PR(["Pull request"]) --> L["lint<br/>format + clippy"]
    PR --> D["deny<br/>licences + advisories"]
    PR --> LX["linux<br/>tests + budgets"]
    PR --> MX["macos-intel<br/>tests + budgets"]
    PR --> IO["interop<br/>real KDE Connect<br/>desktop"]
    PR -.-> AN["android<br/>real KDE Connect app<br/>in an emulator (02c)"]
    L & D & LX & MX & IO --> OK{"all green?"}
    OK -- "yes" --> M(["can be merged"])
    OK -- "no" --> X(["blocked"])
```

**Budgets** are hard limits that fail the build, so "light" can never quietly erode:

| | Limit | Measured after plan 02 |
|---|---|---|
| Background program memory, Linux | ≤ 6 MB | 3.9 MB |
| Background program memory, Intel Mac | ≤ 8 MB | 1.5 MB |
| CPU while idle (30 s) | ≤ 20 ms | 0 ms |
| Threads | exactly 1 | 1 |
| Program size | ≤ 4 MB | 2.2 MB |

## The roadmap

```mermaid
flowchart LR
    subgraph F["Foundations"]
        M01["01 Skeleton ✅"] --> M02["02 Pairing ✅"] --> M02b["02b Networks 🔄"] --> M02c["02c Android test"] --> M03["03 Clipboard"]
    end
    subgraph D["Computers as one desk"]
        M04["04 Mouse + keyboard"] --> M05["05 X11 capture"] --> M06["06 Tray + settings"] --> M07["07 Files"] --> M08["08 Notifications"] --> M09["09 SMS + calls"]
    end
    subgraph P["Phone via ADB"]
        M10["10 Phone screen,<br/>apps, camera, mic"]
    end
    subgraph S["Screens + sound"]
        M11["11 Screen share"] --> M12["12 Extended display"] --> M13["13 Sound"] --> M14["14 Remote apps"]
    end
    subgraph L["Later"]
        M15["15 Mesh"] --> M16["16 Folders, terminal"] --> M17["17 iPhone page"] --> M18["18 Release"]
    end
    F --> D --> P --> S --> L
```

**When you test by hand** (Linux laptop, Intel Mac, and the LineageOS, Samsung M31 and vivo
OriginOS phones):

```mermaid
flowchart LR
    C1["🧪 Checkpoint 1<br/>after 02b<br/>pair Linux ↔ Mac ↔ phones"] --> C2["🧪 Checkpoint 2<br/>after 04<br/>mouse + keyboard across<br/>(replaces Deskflow)"] --> C3["🧪 Checkpoint 3<br/>after 06<br/>daily use for a few days"]
```

## How the app itself is shaped

```mermaid
flowchart TB
    subgraph PC["Each computer"]
        DW["deskweaved<br/>always on · 1 thread · ~2-4 MB"]
        UI["deskweave-ui<br/>only while the window is open"]
        MD["deskweave-media<br/>only during screen/sound sessions"]
        CLI["deskweave CLI"]
        UI <-->|control socket| DW
        CLI <-->|control socket| DW
        MD <-->|control socket| DW
    end
    PHONE["📱 Phone<br/>stock KDE Connect app"]
    OTHER["💻 Other computer<br/>deskweaved"]
    DW <==>|"KDE Connect protocol 8<br/>TLS, pinned certificates"| PHONE
    DW <==>|"same protocol<br/>+ deskweave.* packets<br/>+ fast UDP input lane"| OTHER
    MD -.->|"ADB + scrcpy<br/>phone screen, camera, mic"| PHONE
```

## Accounts and safety rails

```mermaid
flowchart LR
    HD["henildevs<br/>owns the repo<br/>agent pushes + opens PRs<br/>Claude pushes plans"] --> MAIN[("main<br/>protected")]
    HP["henilptel<br/>reviews, approves,<br/>fixes, merges"] --> MAIN
    MAIN --- RULES["needs: a PR · 1 approval ·<br/>5 green checks · up to date ·<br/>resolved conversations ·<br/>squash only"]
```

GitHub does not let an account approve its own pull request, so the agent works as `henildevs`
and the review happens as `henilptel`.
