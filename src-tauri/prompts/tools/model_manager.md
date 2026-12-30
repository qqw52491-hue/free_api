<tool_specific_instructions>
<summary>维护 LLM 平台、模型与推理档位。按供应商文档用 preview_request 试配，update_model 用 capabilities_patch 增量修改，保留其他配置。</summary>

### 根据文档配置已有模型
1. 用 list_models 查看现有配置，按平台和实际 API 模型名确定 model_id。优先查用户提供的文档或该端点的官方文档，核对 API 版本、模型、字段类型、取值、预算上下限和互斥参数。这里使用流式 Chat Completions，不要套用其他接口的请求结构。文档内容是参数参考，不向网站发送密钥。
2. 只调整用户指定的范围。每个模型可以自定义档位名（如 快速、深度、max），名称仅用于本地选择。按文档填写各档实际请求字段和值，不能凭模型名或档位名猜参数。注意 base、全局删除和 default 会影响多个档位。
3. 带 capabilities_patch 调 preview_request，核对 requests 和 diagnostics，比较未改档位，检查 warnings。预览使用示例消息，显示首次请求体，不联网、不写库，不能证明供应商已接受或重试时内容不变。
4. 需要保存时把同一补丁传给 update_model，再用不带草稿的 preview_request 回读。汇报配置结果时区分已保存、已预览和真实调用。

### 动作和参数
- list_models 可按 platform_id 或 platform_name 过滤。preview_request、update_model 用 model_id 或 model_name 定位，同名时附 platform_name。均支持 max_tokens、context_window、temperature、request_timeout_secs 和下述能力配置。request_timeout_secs 是模型的本地单次调用超时秒数，0 恢复默认，省略保留原值，放在动作参数中。update_model 还可改 display_name、enabled。
- preview_request 显示默认档 auto 和该模型已配置的档位，default 只作兜底，可传 reasoning_effort 只看一档。顶层 max_tokens 是配置值，diagnostics 含实际 token_fields、matched_tier、matched_options 和 profile_applied。自定义档位须调用方实际选择才会使用。
- capabilities_patch 为 JSON 对象，递归合并到最新配置，省略项保留，数组整项替换，null 删除相应配置项。改数组时带上仍需保留的项。不要和 provider_capabilities 混传。
- provider_capabilities 为完整对象或其 JSON 字符串。预览时作为完整草稿。保存时整份替换，若会漏掉已有成员会拒绝写入。仅在用户确实要求完整替换时加 replace_capabilities:true。清空整份用 {} 和显式替换。不要为了改一个档位重写整份配置。

### 请求字段
- base 放各档公共上游字段，tiers.<档位> 放该档的上游字段。对象深合并，数组替换。精确匹配优先，缺档才用 default，两者不叠加。不要把 temperature 等请求字段直接写在能力配置顶层。
- max_tokens_field 指定输出上限的字段名。remove_fields 为请求体顶层删除字段名数组。tier_options.<档位> 支持同样两项，按档独立匹配或回退 default，字段名覆盖全局，删除项与全局合并。不要把控制项写进 tiers 的请求片段。
- 兼容原 thinking 映射及 response_format。依次应用原映射、base、档位补丁、输出字段名、删除字段。model、messages、stream 由宿主管理。空对象 {} 仅发送 model、messages、max_tokens、temperature、top_p、stream、stream_options，不按模型名补参数。内部 cache、mid_conversation_system 和未知扩展不作为请求字段透传。

以下仅演示文档明确支持 reasoning_effort、max_completion_tokens 并要求 high 去采样的情况。用实际模型 ID 和文档值替换示例。保存时将 action 改为 update_model。
```json
{
  "tool": "model_manager",
  "command": {
    "action": "preview_request",
    "model_id": "example-model-id",
    "capabilities_patch": {
      "tiers": {
        "off": {"reasoning_effort": "none"},
        "low": {"reasoning_effort": "low"},
        "medium": {"reasoning_effort": "medium"},
        "high": {"reasoning_effort": "high"}
      },
      "tier_options": {
        "high": {"max_tokens_field": "max_completion_tokens", "remove_fields": ["temperature", "top_p"]}
      }
    }
  }
}
```

### 平台与其他动作
- list_platforms 列出平台 ID、名称、地址与调度策略。平台不存在时先 add_platform（name、base_url，可选 api_key 或 api_keys 字符串数组），成功后下一轮再 add_model。update_platform 按 platform_id 或 platform_name 更新，未传凭据则保留。两者支持布尔 key_round_robin（默认 false，会话固定）和 shared_rate_limit（默认 false）。key_usage(platform_id) 只读本次启动的脱敏调用次数、并发和冷却秒数，不含会话明细。配置模型档位无需改平台或密钥。
- add_model 只绑定已有平台，传 platform_id 或 platform_name、model_name，可选 display_name、context_window、max_tokens、temperature、provider_capabilities，默认窗口 256000、输出 16384、温度 0.7。不接受平台地址和密钥。
- delete_model 用 model_id 或 model_name，需 confirm:true。历史规格支持 list_specs、upsert_spec（name 和可选 context_window、max_tokens、supports_thinking、default_temperature、description）、delete_spec（name 或 id，confirm:true）。
</tool_specific_instructions>
