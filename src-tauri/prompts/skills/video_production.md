---
name: video_production
related_skills: kinetic-reel, painted-animation
description: 程序化视频/动画制作（Procedural Video in Code）。当用户要求制作视频、动画短片、动态排版片、产品宣传片、音乐 MV、手绘风格动画时触发。可复用 opus-video-skills 工程模板（每帧是时间纯函数，无头 Chrome 逐帧渲染 + FFmpeg 编码）。
when_to_use: 制作 MP4 视频、动画短片、动态排版/运镜短片、产品宣传视频、音乐可视化、手绘水彩动画、3D 几何视觉片头时。
---

# 程序化视频制作专家 (Video Production Expert)

## 0. 先定位本机资源

按当前命令环境选择语法。查看手册开头的关联 Skill 位置。使用对应模板的 directory 作为脚本、references 和 template 的基准，manual 是手册文件。位置缺失时用 skill_manager.resolve(name) 核对。下面是 opus-video-skills 的常见布局。缺少模板时可依项目现有工具制作，说明实际使用的方案。
按需用 mcp_manager 的 runtime_status 查询 Node、Chrome、ffmpeg、ffprobe。它只查本机文件，版本和可用性以实际执行为准。

```
<实际模板根目录>/
├── kinetic-reel/       → 3D 动态排版 / 产品宣传片 / 作品集 / 开场片头
│   ├── SKILL.md        → 完整工作流说明（必读）
│   ├── references/style-guide.md → 色值/字体/坐标/运镜配方（必读全文）
│   ├── references/sound.md       → 配乐合成说明
│   ├── template/       → 可运行的 17s 演示（reel.js 含全部视觉原语）
│   ├── examples/work-reel-26/    → 84s 真实成品实例
│   └── scripts/new_project.sh    → 脚手架脚本
└── painted-animation/  → 水彩手绘插画 / 音乐 MV / 动态歌词短片
    ├── SKILL.md        → 完整工作流说明（必读）
    ├── template/       → p5.js + p5.brush 水彩笔刷工程
    │   └── ANIMATION_GUIDE.md    → 角色动画原语（蓄力/挤压拉伸/惯性）
    └── examples/xiaozhen/        → 31s 成品实例
```

## 1. 风格选择（选错方向=先天废品）

| 需求 | 用哪个 |
|---|---|
| 产品宣传/作品集/数据展示/片头/HUD 风格 | **kinetic-reel** |
| 音乐 MV/歌词动画/水彩插画故事/角色绘本感 | **painted-animation** |
| ⚠️ 角色骨骼级 3D 动画（人物拧魔方/打斗/舞蹈） | **两者都不对口**——kinetic 强项是排版与抽象几何，painted 是 2D 插画风。接此类需求须先向用户说明局限：可做的是"几何化角色示意"而非真实骨骼动画 |

## 2. 制作

- 选用模板时参考对应 SKILL.md、风格或动画指南与示例。若有 Bash 可调用所选模板的 scripts/new_project.sh，路径用引号包裹。Windows 没有 Bash 时可复制模板到新目录，根据脚本说明补齐配置，保留已有工程。
- 按时长组织分镜，列出每镜的标题、动作、转场和声音。按模板修改 reel/cues.js 和 reel/reel.js 等入口。

## 3. 渲染与验证

按模板支持的参数指定实际浏览器路径。也可用 local_shell 的 env 传 CHROME_PATH，将 cwd 设为工程目录。需要短临时目录时使用本机独立的临时子目录，避免多个任务共享浏览器资料目录。

以下命令逐条执行，示例帧率为 24，渲染与编码使用同一帧率。先检查接触表，再渲染全片。编码失败可复用已生成的帧。

```text
node render.mjs --sheet=1,4,7,10 --cols=3 --w=640 --out=out/check/sheet.jpg
node render.mjs --frames --workers=4 --fps=24
node render.mjs --encode --audio=score.m4a --out=out/reel.mp4 --fps=24
ffprobe -v error -show_entries format=duration -i out/reel.mp4
```

- `renderer.domElement` 必须 `document.body.appendChild` 挂载——否则 canvas
  不存在，Puppeteer 截图必黑
- 确定性渲染：禁用 `millis()`/`requestAnimationFrame` 实时循环，帧态只能是
  `frameIdx`/`t` 的纯函数

## 4. 交付披露义务

- 声明产物路径 + 时长/分辨率/帧数（ffprobe 实测值）
- 如实说明实际看过的画面和播放范围。只生成接触表或读取媒体信息时，说明未视觉复核。
- 风格选型若偏离两大模板强项，必须明示近似程度
