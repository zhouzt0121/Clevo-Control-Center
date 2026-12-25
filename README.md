# Clevo Control Center

> 纯 Rust 原生 Windows 蓝天（Clevo）控制中心 · COUI（ColorOS 17「凝光视效」）视觉风格 · 单文件 exe，零 Python / 零 WebView

针对 **雷神 911（蓝天模具 `V350SNX-HL`）** 定制并真机验证：BIOS `1.07.02RQLM1` · i7-13650HX + RTX 4060 Laptop · Windows 11。  
界面视觉参考 [ItosEO/COUI-Kit](https://github.com/ItosEO/COUI-Kit)，协议层复用 [BoringNeko/Clevo-cc30-linux](https://github.com/BoringNeko/Clevo-cc30-linux) 的纯 Rust 协议 crate `clevo-proto`，并通过官方 `InsydeDCHU.dll` 与 EC 通信（无需管理员权限、无需额外驱动）。

![概览页](screenshots/overview.png)

- 当前版本：**v0.4.1**（`Cargo.toml` workspace version）
- 成品：`clevo-cc-win.exe`（约 5 MB，Windows GUI 子系统，无控制台黑框，自带单实例互斥）
- 下载：成品 exe 通过 [GitHub Releases](https://github.com/zhouzt0121/Clevo-Control-Center/releases) 发布，仓库内只保留源码与文档

---

## 目录

1. [功能一览](#功能一览)
2. [使用方式](#使用方式)
3. [风扇曲线导入 / 导出格式](#风扇曲线导入--导出格式)
4. [如何重新编译](#如何重新编译)
5. [源码结构](#源码结构)
6. [硬件协议速查](#硬件协议速查)
7. [配置与运行文件](#配置与运行文件)
8. [安全边界与已知限制](#安全边界与已知限制)
9. [真机验证与测试](#真机验证与测试)
10. [版本记录](#版本记录)
11. [致谢与许可](#致谢与许可)

---

## 功能一览

窗口顶部有 6 个页面：**概览 / 风扇与曲线 / 键盘背光 / 快捷开关 / 性能模式 / 诊断**；右上角可切换深 / 浅色主题，并显示当前性能档与实时状态胶囊。

### 1. 概览

- 5 张 KPI 卡片：CPU 风扇、GPU 风扇、南桥风扇（RPM + 占空比）、CPU 温度、GPU 核心温度（含实时功耗）。
- **实时趋势**图：60 点历史曲线，可切换查看温度 / 风扇转速等指标。
- **系统与电源**：CPU 占用率、GPU 占用率、GPU 功耗、内存占用（Win32 + NVML 读取）。
- **快捷风扇控制**：胶囊分段一键切换风扇模式（自动 / 安静 / 全速 / Max-Q / IFSC / 自定义）。

### 2. 风扇与曲线

- **三风扇实时状态**：CPU、GPU、南桥（`Fan4 / Fan_Sys`）的转速、占空比、温度。南桥风扇低负载停转（0 RPM）属 EC 温控正常行为。
- **风扇模式**：自动 `0` / 安静 `8` / 全速 `1` / Max-Q `5` / IFSC `9` / 自定义 `6`，写入后同步回写原厂 AppSettings 页 4 偏移 5。
- **三风扇 10 段自定义曲线（10°C ~ 120°C）**：
  - 可分别编辑 CPU / GPU / 南桥三条曲线，每条 10 个温度点，拖拽或选中点后用数值框精确调整温度与转速百分比（0~100%），并显示估算 RPM。
  - `保存并启用自定义`：按原厂顺序先切「自定义」档，再写入 RPM 表（CPU+GPU 走 `PK04/41`，南桥走 `PK04/43`），立即生效，并同步写入 CC40 的 `C:/ComboKey/profile_Fan.xml`（自动保留 `.clevo_cc.bak` 备份）。
  - `恢复出厂曲线` / `恢复已存曲线` / `重新读取 EC` / `导出曲线` / `导入曲线`。

### 3. 键盘背光

- 灯效实时预览、预设颜色、精确 RGB 调色、亮度滑条。
- 灯效模式：**静态 / 呼吸 / 波浪 / 彩虹循环 / 随机**（命令 103，`KBTP=6`，静态色走原厂色彩缩放公式），支持约 0.3 秒软件渐变过渡。
- **覆盖引导灯效（Override Boot Effect）**：写 AppSettings 页 2 偏移 7 并向命令 `121` 发送 `0x1E000001`（开）/ `0x1E000000`（关）。

### 4. 快捷开关

全部在后台线程执行、UI 不阻塞，写入后尽量回读校验：

| 分组        | 项目                                                | 说明                                                                                                                                   |
| --------- | ------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| 键盘热键与设备开关 | Win 键锁、Win-Fn 交换、Fn 键锁                            | 三个参数固件要求一起写入：`PK04` selector 25 原子写入 + AppSettings p1[36..38] 同步。**Win 键锁 p1[37]：2=锁定 / 1=解锁**；Fn 键锁 p1[36]：1=锁；Win-Fn 交换 p1[38]：1=开 |
|           | 触摸板                                               | AppSettings p1[10]：1=开 / 0=关；状态变化时先模拟原厂 `Win+Ctrl+F24` 热键再写状态                                                                        |
|           | 摄像头                                               | 命令 34 + AppSettings p1[6]：1=开 / 0=关（硬件级断开 USB）                                                                                       |
| 系统锁键与网络   | Caps Lock / Num Lock / Scr Lock                   | 读取 `GetKeyState(vk) & 1`；仅在与目标不一致时发送一次按键                                                                                             |
|           | 飞行模式                                              | 命令 `121/26` + `user32!SetAirplaneMode` + `109`                                                                                       |
| 蓝光、亮度与声音  | 蓝光滤镜 0~10                                         | GDI `SetDeviceGammaRamp` 原厂曲线算法 + AppSettings p1[34]（档位×10）                                                                          |
|           | 屏幕亮度 0~100                                        | 后台隐藏调用 WMI `WmiMonitorBrightnessMethods`（`Invoke-CimMethod`），设置后回读校验                                                                 |
|           | 系统音量 0~100                                        | 纯 Rust CoreAudio COM vtable 直连（主音量标量）                                                                                                |
| 显卡输出模式    | Discrete GPU only（独显直连，UID 2）/ MSHybrid（混合，UID 3） | `PK04/21` 读取当前生效模式与支持掩码，`PK04/22` 写入下次启动目标。**写入后需手动重启电脑才生效，本软件绝不自动重启**                                                               |

### 5. 性能模式

- 四个性能档位：安静 Quiet `0` / 省电 Power Saving `1` / 性能 Performance `2` / 娱乐 Entertainment `3`。
- 切换前校验固件门控（PSF4 bit2 / PSF5 bit0），写入后通过 H2RAM 回读 EC 内部寄存器确认生效，并显示 EC[0x01D9] 原始字节。
- **Mode 4（增强 `0x42`）只读显示，永不写入**（见[安全边界](#安全边界与已知限制)）。

### 6. 诊断

- 外观与运行偏好：凝光轮廓光与内晕、鼠标跟手光（Spotlight）、**启动时恢复已保存配置**（默认关闭）。
- 硬件与驱动诊断报告：OEM/型号、主板/BIOS、CPU、GPU、通信 DLL 路径、`CCDCHUService` / `AcpiBridge` 服务状态、GCMD 门控、命令 12 原始缓冲等，可一键复制 JSON 诊断报告或刷新。

### 系统托盘

- 左键单击托盘图标：打开 / 唤回主窗口；点击窗口右上角 X 仅隐藏到托盘继续运行。
- 右键菜单：打开控制中心界面、性能模式（安静 / 省电 / 性能 / 娱乐）、风扇模式（自动 / 全速）、退出应用、退出并恢复风扇为自动。

---

## 使用方式

- **启动**：直接运行 `clevo-cc-win.exe`（放在任意目录均可，程序会在同级自动创建 `assets/`、`config/`、`logs/`），也可以自行创建快捷方式或 `.vbs` 启动器。
- **退出**：托盘右键 →「退出应用」或「退出并恢复风扇为自动」。
- **命令行参数**：

| 参数                  | 作用                                                                                                   |
| ------------------- | ---------------------------------------------------------------------------------------------------- |
| `--page N`          | 启动时直接打开第 N 页（0=概览 1=风扇与曲线 2=键盘背光 3=快捷开关 4=性能模式 5=诊断）                                                 |
| `--self-test`       | 真机自检：性能模式 / 风扇模式 / 自定义曲线 / RGB15 灯效，结果写入 `logs/self_test_report.json`（会短暂切换风扇全速并恢复自动、切换背光为蓝色）        |
| `--self-test-extra` | 扩展自检：键锁 / 触摸板 / 摄像头 / 飞行模式 / 蓝光 / 亮度 / 音量 / 覆盖引导灯效 / GPU MUX 只读探测，结果写入 `logs/extra_test_report.json` |

---

## 风扇曲线导入 / 导出格式

「导出曲线」与「导入曲线」使用 comdlg32 原生文件对话框（默认目录 `C:/ComboKey`，默认文件名 `clevo_fan_curves.json`）。

导出格式（`format = clevo-cc-fan-curves`, `version = 1`）：

```json
{
  "format": "clevo-cc-fan-curves",
  "version": 1,
  "fans": {
    "cpu": {
      "max_rpm": 5450,
      "points": [
        { "temp": 10, "duty": 20 },
        { "temp": 20, "duty": 30 }
      ]
    },
    "gpu": { "max_rpm": 5330, "points": [ /* 10 个点 */ ] },
    "sys": { "max_rpm": 6500, "points": [ /* 10 个点 */ ] }
  }
}
```

- 每条曲线必须正好 **10 个点**；点可写成 `{"temp":30,"duty":45}` 或 `[30,45]`。
- 温度范围 10~~120°C 且必须严格递增，转速 0~~100%；导入时会自动 `sanitize`（越界钳制、重复温度顺延）。
- 键名兼容：CPU 可用 `cpu` / `fan1` / `CPU`，GPU 可用 `gpu` / `gpu1` / `fan2` / `GPU`，南桥可用 `sys` / `fan4` / `southbridge` / `SYS` / `南桥`；也允许省略外层 `fans` 直接给出三个键。
- 导入只更新界面里的待保存曲线（标记「有未写入的修改」），仍需点击 `保存并启用自定义` 才会写入 EC。

---

## 如何重新编译

本机没有 MSVC C++ `link.exe`，使用 Rust 自带的 `rust-lld` + Windows SDK `Lib` 即可（`.cargo/config.toml` 已配置 `rust-lld` 链接器与清华 Cargo 镜像源）。

- 双击 `build.cmd`：自动设置 `LIB` 环境变量 → `cargo build --release` → 把 `target\release\clevo-cc-win.exe` 复制到项目根目录。
- 或命令行执行：

```cmd
set LIB=C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\um\x64;C:\Program Files (x86)\Windows Kits\10\Lib\10.0.26100.0\ucrt\x64
D:\Rust\toolchain\bin\cargo.exe build --release
copy /y target\release\clevo-cc-win.exe .\clevo-cc-win.exe
```

- 运行单元测试：`cargo test --release --workspace`（当前 62 + 3 通过，1 个 `#[ignore]` 真机探测）。
- 注意：覆盖根目录 `clevo-cc-win.exe` 前需先退出正在运行的程序（exe 被占用时复制会失败）。

---

## 源码结构

```
clevo-cc-rs/
├─ clevo-cc-win.exe          # 成品（本地构建产物，不随仓库提交；通过 GitHub Releases 发布）
├─ build.cmd                 # 一键构建脚本
├─ Cargo.toml / Cargo.lock   # 工作区与依赖（eframe 0.31 glow、serde、windows-sys 0.61）
├─ .cargo/config.toml        # rust-lld 链接器 + 清华镜像
├─ assets/                   # icon.ico（托盘/窗口图标）、icon.rgba（64×64 窗口图标）
├─ config/settings.json      # 运行配置（首次启动自动生成）
├─ logs/                     # self_test_report.json / extra_test_report.json / fatal.log / run_error.log
├─ screenshots/overview.png  # 界面截图
├─ crates/clevo-proto/       # 原样复用的纯 Rust 协议 crate（MIT OR Apache-2.0，62 个单测）
└─ src/
   ├─ main.rs                # 入口、单实例、窗口、6 个页面、曲线编辑器、托盘联动、--self-test
   ├─ coui.rs                # COUI 凝光视效组件（配色、轮廓光、跟手光、弹簧缓动、开关、滑条、分段选择器）
   ├─ state.rs               # 共享状态、配置 JSON 持久化、2 秒轮询线程、串行动作工作线程
   ├─ win_dchu.rs            # InsydeDCHU.dll 动态加载（LoadLibraryW/GetProcAddress）与调用锁
   ├─ hw.rs                  # 硬件高层动作：风扇模式、性能模式 H2RAM 校验、RGB15
   ├─ fan10.rs               # 三风扇 10 段 RPM 表：解析/写入/profile_Fan.xml 镜像/JSON 导入导出
   ├─ extra.rs               # 快捷开关、蓝光 gamma、CoreAudio 音量、WMI 亮度、GPU MUX、覆盖引导灯效
   ├─ sysmon.rs              # Win32 系统监控 + nvml.dll 动态加载读 GPU 占用/功耗/温度
   ├─ tray.rs                # 纯 Win32 Shell_NotifyIconW 托盘图标与右键菜单
   └─ filedlg.rs             # comdlg32 原生打开/保存文件对话框
```

### 架构与并发模型

| 层     | 实现                                                                                                                                                                            |
| ----- | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| 最终产物  | 单个原生 PE `clevo-cc-win.exe`（约 5 MB），Windows GUI 子系统，单实例互斥锁                                                                                                                     |
| 图形界面  | `egui / eframe 0.31`（OpenGL `glow` 后端）自绘，中文字体自动加载系统微软雅黑（`msyh.ttc`）                                                                                                           |
| 硬件通道  | 直接调用官方 `InsydeDCHU.dll` 导出函数：`GetDCHU_Data_Buffer` / `GetDCHU_Data_Integer` / `SetDCHU_Data`，MSIX 版本额外使用 `SetDCHU_DataEx`（`PK04` 包命令）与 `ReadAppSettings` / `WriteAppSettings` |
| 协议编解码 | `crates/clevo-proto`：`parse_fan_status`、`parse_curve`、`build_subcommand_payload`、`capabilities_from_gcmd` 等                                                                   |
| 并发模型  | 后台 2 秒轮询线程更新共享快照与 60 点历史；独立串行动作工作线程通过 `mpsc` 处理所有写入命令，界面线程永不阻塞；动作互斥锁保证 EC 命令不交错                                                                                               |

---

## 硬件协议速查

> 以下均为真机逆向 + A/B 实测结论，修改相关代码前请先阅读。

### DCHU 命令

| 命令                            | 用途         | 关键字节 / 说明                                                                                                                                                            |
| ----------------------------- | ---------- | -------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `12`                          | 风扇实时状态     | CPU 周期 `[2..3]` BE、GPU `[4..5]`、温度 `[18]` CPU / `[21]` GPU / `[24]` GPU2、占空 `[16]/[19]/[22]`；南桥 Fan_Sys：周期 `[36..37]` BE、占空 `[38]`、温度 `[40]`                         |
| `13`                          | 风扇/灯效信息    | FANQ `[12]`、init_mode `[14]`、KBTP `[15]`、`[43]` bit0 = Override Boot 支持位                                                                                             |
| `14`                          | 旧 4 点曲线    | 本机 `RPM_FanControl=1`，该路径无效，不再使用                                                                                                                                     |
| `121` 子命令                     | 风扇/性能/灯效开关 | `1`=风扇模式（0 自动 / 8 安静 / 1 全速 / 5 Max-Q / 9 IFSC / 6 自定义）；`24`=关闭睡眠定时；`25`=性能模式（0 安静 / 1 省电 / 2 性能 / 3 娱乐）；`26`=飞行模式；`0x1E`=覆盖引导灯效                                     |
| `103`                         | RGB15 键盘背光 | `KBTP=6`；静态 / 呼吸 / 波浪 / 彩虹循环 / 随机模式字                                                                                                                                 |
| `107` + `115`                 | 性能模式回读     | 经 H2RAM 读 EC[0xD9]                                                                                                                                                   |
| `34`                          | 摄像头 CCD    | 写 1=开 / 0=关                                                                                                                                                          |
| `PK04`（`SetDCHU_DataEx`，命令 4） | 包命令        | selector `21` 读 GPU MUX、`22` 写目标；`25` 键锁三参数；`40` 读 Fan1@0/Fan2@128；`41` 写 Fan1(16..127)+Fan2(128..239)；`42` 读 Fan3@0/Fan4@128；`43` 写 Fan3 模板(16..127)+Fan4(128..239) |

### RPM 10 段风扇表（112 字节）

- 前提：BIOS 特性字节 20 bit4 `RPM_FanControl=1`。**必须先切自定义模式（`121/1=6` + AppSettings p4[5]=6）再写表**，顺序反了不生效。  
  |  |  |  
  | --- | --- |
- 布局：`[0]` ID(`0xC0|编号`) `[1..8]` 温度阈值 `[8..10]` 怠速 RPM `[10..12]` 最大 RPM `[12..14]` Turbo RPM `[22..32]` temp_down `[32..42]` temp_up `[42..62]` rpm_down(BE) `[62..82]` rpm_up(BE) `[82..92]` duty_up `[92..102]` duty_down `[102..112]` time。
- 生成规则：`temp_down[0]=0`、`temp_down[i]=temp[i-1]+1`、`rpm=round(max_rpm*pct/100)`、`duty_up=26`、`duty_down=10`、`time_down=6`、`time_up=1`。
- 写 `PK04/43` 时 Fan3 必须使用读到的模板，**不可填全零**（会导致 DLL 崩溃）。

### AppSettings 偏移

| 位置         | 含义                                                |
| ---------- | ------------------------------------------------- |
| p1[1]      | 当前 Profile 索引                                     |
| p1[6]      | 摄像头：1=开 / 0=关（配合 `SetWMI(34, v)`）                 |
| p1[10]     | 触摸板：1=开 / 0=关                                     |
| p1[34]     | 蓝光档位 × 10                                         |
| p1[36..38] | 键锁三字节：fn（1=锁/2=否）、win（**2=锁/1=解锁**）、swap（1=开/2=关） |
| p2[7]      | Override Boot                                     |
| p4[5]      | 风扇模式值（0/8/1/5/9/6）                                |
| p4[9]      | SlowFan                                           |

---

## 配置与运行文件

| 路径                                      | 说明                                                                                         |
| --------------------------------------- | ------------------------------------------------------------------------------------------ |
| `config/settings.json`                  | 界面主题、轮廓光/跟手光、RGB 开关/颜色/亮度/模式、覆盖引导灯效、风扇模式、已保存/出厂 RPM 曲线、性能档、GPU 目标、`apply_saved_on_start` 等 |
| `C:/ComboKey/profile_Fan.xml`           | 原厂 CC40 风扇曲线配置；本软件保存自定义曲线时同步写入当前 Profile 的 FanModule 0/1/3，并生成 `.clevo_cc.bak` 备份          |
| `logs/self_test_report.json`            | `--self-test` 输出                                                                           |
| `logs/extra_test_report.json`           | `--self-test-extra` 输出                                                                     |
| `logs/fatal.log` / `logs/run_error.log` | 启动/运行异常记录                                                                                  |

---

## 安全边界与已知限制

- **禁写 Mode 4（`0x42`）**：绕过 180W 降功保护、需 230W+ 适配器。仅只读显示（若被外部工具开启会显示「增强」并可直接切回普通档）。
- **GPU MUX 切换只写「下次启动目标」**，不自动重启；当前生效模式以 `PK04/21` 回读为准。
- 不写 FlexiCharger 充电阈值（本机 BIOS 对应 `PK04` 子命令返回全零）。
- 覆盖引导灯效、触摸板、摄像头、亮度、音量、蓝光等均在写入后做回读校验；失败时以 toast 提示。
- 南桥风扇曲线同样受 EC 表头启停温度门控（约 59/55°C），低温停转/不升速属正常。
- 仅适配蓝天 `V350SNX-HL` 模具与上述 BIOS；其他机型命令语义可能不同，请勿直接套用。

---


## 真机验证与测试

- `cargo test --release --workspace`：`clevo-cc-win` 3 个 `fan10` 单测 + `clevo-proto` 62 个协议单测全部通过（另有 1 个 `#[ignore]` 真机探测 `live_probe::probe_live_state`）。
- `clevo-cc-win.exe --self-test`：性能模式 娱乐→性能→娱乐（H2RAM 回读一致）、风扇模式 全速→自动、自定义曲线写入并恢复出厂快照、RGB15 静态/亮度/开关/渐变/睡眠定时，报告见 `logs/self_test_report.json`。
- `clevo-cc-win.exe --self-test-extra`：键锁/触摸板/摄像头/飞行模式/蓝光/亮度/音量/覆盖引导灯效/GPU MUX 探测，报告见 `logs/extra_test_report.json`。
- 三风扇 10 段 RPM 曲线已通过真机 A/B 写入验证：CPU/GPU/南桥转速跟随曲线变化。

---

## 版本记录

| 版本     | 内容                                                                                                                                                   |
| ------ | ---------------------------------------------------------------------------------------------------------------------------------------------------- |
| v0.2   | 初始纯 Rust 版本：概览 / 风扇 / 键盘背光 / 性能模式 / 诊断五页，COUI 凝光视效自绘，托盘，自检                                                                                           |
| v0.3   | 新增三风扇（CPU/GPU/南桥）监控；键盘背光覆盖引导灯效与 5 种灯效模式；新增第 6 页「快捷开关」（键锁三件套、触摸板、摄像头、飞行模式、Caps/Num/Scr Lock、蓝光 0~~10、亮度 0~~100、音量 0~100、Discrete GPU only / MSHybrid） |
| v0.3.1 | 修正触摸板/摄像头开关极性并加回读校验；锁键状态改用 `GetKeyState`；亮度改用 `Invoke-CimMethod` 并回读；修复风扇页布局溢出与风扇模式读取                                                                |
| v0.3.2 | 修正 Win 键锁极性（p1[37]==2 为锁定）；完善南桥风扇信息与曲线展示                                                                                                             |
| v0.4.0 | 自定义风扇曲线改为官方 RPM 10 段表机制（三风扇均可编辑，10~120°C），保存立即生效并同步 `profile_Fan.xml`；删除两块只读南桥面板                                                                     |
| v0.4.1 | 品牌文案更新为「Clevo Control Center」与「Rust By 大口吃饭」；新增风扇曲线 JSON 导入 / 导出（原生文件对话框）；整理源码：清零全部编译告警，移除废弃的 4 点曲线写入与未使用代码，重写 README                                |

---

## 致谢与许可

- 协议 crate `crates/clevo-proto` 来自 [BoringNeko/Clevo-cc30-linux](https://github.com/BoringNeko/Clevo-cc30-linux)（**MIT OR Apache-2.0**），保留原始版权与许可声明。
- 视觉设计参数（`#0080FF` / `#1A8CFF` 强调色、24px 分组圆角、44×24 开关、40px 分段选择器、轮廓光与跟手光概念）参考 [ItosEO/COUI-Kit](https://github.com/ItosEO/COUI-Kit)（MPL-2.0）；`src/coui.rs` 全部为面向 `egui` 的原创 Rust 实现，不含 COUI-Kit 的 Kotlin/Java 源码。
- ColorOS 为 OPPO 商标；Clevo / Control Center 名称归其各自所有者。本项目为个人非官方工具，详见 `NOTICE.md` 与 `LICENSE-MIT.txt`。
