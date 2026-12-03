-- LocalDictation CyIME 纠错助手（原生 Lua Tool 插件，无需修改 CyIME APK）
-- 打开面板时自动向 LocalDictation 服务端请求「豆包对照 + 联网/音近」即时候选，
-- 顶部候选栏直接给出可点选替换的正确文本；点击任意候选即替换上屏并自动学入词库。

local plugin = {}

local KEY_SERVER_URL = "serverUrl"
local KEY_SERVER_PROFILES = "serverProfiles"
local KEY_ACTIVE_SERVER = "activeServer"
local KEY_API_KEY = "apiKey"
local QUICK_TIMEOUT_MS = 4000
local LIVE_DOUBAO_TIMEOUT_MS = 20000

local lastCommitted = ""
local originalText = ""
local revisedText = ""
local lastFetchedKey = ""
local matchedUtteranceId = ""
local doubaoStatus = ""
local candidates = {}
local notice = ""
local awaitingRefresh = false

local function trim(s)
  return (s or ""):match("^%s*(.-)%s*$")
end

local function endpointProfiles()
  local raw = trim(host.config.get(KEY_SERVER_PROFILES) or "")
  local decoded = raw ~= "" and host.json.decode(raw) or nil
  local profiles = {}
  if type(decoded) == "table" then
    for _, item in ipairs(decoded) do
      if type(item) == "table" then
        local name = trim(item.name or "")
        local url = trim(item.text or ""):gsub("/+$", "")
        if url ~= "" then
          profiles[#profiles + 1] = {
            name = name ~= "" and name or ("服务端 " .. tostring(#profiles + 1)),
            url = url,
          }
        end
      end
    end
  end

  -- Keep the old single-address setting as a selectable profile for upgrades.
  local legacy = trim(host.config.get(KEY_SERVER_URL) or ""):gsub("/+$", "")
  local legacyFound = false
  for _, item in ipairs(profiles) do
    if item.url == legacy then legacyFound = true end
  end
  if legacy ~= "" and not legacyFound then
    profiles[#profiles + 1] = { name = "旧配置", url = legacy }
  end
  return profiles
end

local function profileOption(profile)
  -- Keep the selected setting itself as a URL: CyIME extracts and grants the
  -- configured host only when a config value starts with http:// or https://.
  return profile.url
end

local function baseUrl()
  local selected = trim(host.config.get(KEY_ACTIVE_SERVER) or "")
  local profiles = endpointProfiles()
  for _, profile in ipairs(profiles) do
    if selected == profileOption(profile) or selected == (profile.name .. " — " .. profile.url) then
      return profile.url
    end
  end
  if #profiles > 0 then return profiles[1].url end
  return trim(host.config.get(KEY_SERVER_URL) or ""):gsub("/+$", "")
end

local function authHeaders()
  local headers = {
    ["Content-Type"] = "application/json",
    ["Accept"] = "application/json",
  }
  local key = trim(host.config.get(KEY_API_KEY) or "")
  if key ~= "" then
    headers["Authorization"] = "Bearer " .. key
  end
  return headers
end

local function postJson(path, payload, timeoutMs)
  local base = baseUrl()
  if base == "" then
    return nil, "请先在插件设置中填写 LocalDictation 服务地址"
  end
  local encoded = host.json.encode(payload)
  if not encoded then
    return nil, "JSON 编码失败"
  end
  local resp = host.http.request("POST", base .. path, authHeaders(), host.bin.utf8(encoded), timeoutMs or QUICK_TIMEOUT_MS)
  if not resp then
    return nil, host.http.lastError() or "连不上 LocalDictation 服务端"
  end
  local data = host.json.decode(resp.text or "")
  if resp.status ~= 200 then
    local msg = data and data.error and data.error.message or ("HTTP " .. tostring(resp.status))
    return nil, msg
  end
  if not data then
    return nil, "服务端返回的 JSON 无法解析"
  end
  return data, nil
end

function plugin.getSettingsSchema()
  local profiles = endpointProfiles()
  local initialSelection = profiles[1] and profileOption(profiles[1]) or ""
  local optionLabels = {}
  for _, profile in ipairs(profiles) do
    optionLabels[profile.url] = profile.name .. " — " .. profile.url
  end
  return {
    {
      type = "select",
      key = KEY_ACTIVE_SERVER,
      label = "当前使用的服务端",
      defaultValue = initialSelection,
      optionLabels = optionLabels,
      helpText = "在家用局域网地址，外出时切换到 VPN 地址；下方可添加或管理地址。",
      required = true,
    },
    {
      type = "entries",
      key = KEY_SERVER_PROFILES,
      label = "服务端地址列表",
      placeholder = "例如：http://100.x.x.x:8775",
      helpText = "每条填写一个基础地址，不要带 /v1；名称可写“家里”“VPN”。",
    },
    {
      type = "secret",
      key = KEY_API_KEY,
      label = "访问密钥（可选）",
      helpText = "与服务端 --api-key 一致；未设置时可留空。",
    },
    {
      type = "button",
      key = "testConnection",
      label = "测试连接",
    },
  }
end

function plugin.getOptions(key)
  if key ~= KEY_ACTIVE_SERVER then return nil end
  local options = {}
  for _, profile in ipairs(endpointProfiles()) do
    options[#options + 1] = profileOption(profile)
  end
  return options
end

function plugin.initialize()
  return baseUrl() ~= ""
end

function plugin.onPluginEvent(eventType, payload)
  if eventType == "text_committed" and type(payload) == "table" then
    if payload.is_paste then
      return
    end
    local committed = trim(payload.committed_text or "")
    if committed ~= "" then
      lastCommitted = committed
    end
  end
end

local function fetchInstantCandidates(runDoubao)
  candidates = {}
  local target = trim(revisedText ~= "" and revisedText or originalText)
  if target == "" then
    return
  end
  local timeoutMs = runDoubao and LIVE_DOUBAO_TIMEOUT_MS or QUICK_TIMEOUT_MS
  local data, err = postJson("/v1/instant-candidates", {
    text = target,
    context = lastCommitted ~= target and lastCommitted or "",
    utterance_id = matchedUtteranceId,
    run_doubao = runDoubao and true or false,
    run_wiki = true,
  }, timeoutMs)
  if err then
    notice = err
    return
  end

  matchedUtteranceId = trim(data.utterance_id or "")
  doubaoStatus = trim(data.doubao_status or "")

  if type(data.candidates) == "table" then
    for _, item in ipairs(data.candidates) do
      if type(item) == "table" and type(item.revised) == "string" and trim(item.revised) ~= "" then
        candidates[#candidates + 1] = {
          revised = trim(item.revised),
          wrong = trim(item.wrong or ""),
          right = trim(item.right or ""),
          reason = trim(item.reason or "候选"),
        }
      end
    end
  end

  if #candidates > 0 then
    local top = candidates[1]
    if top.wrong ~= "" and top.right ~= "" then
      notice = top.reason .. "：" .. top.wrong .. " → " .. top.right .. "（点上方候选直接替换并学习）"
    else
      notice = "已自动匹配 " .. tostring(#candidates) .. " 个候选（首选：" .. top.reason .. "），点上方直接替换。"
    end
  elseif doubaoStatus == "cached" or doubaoStatus == "live" then
    notice = "豆包对照结果与当前文本一致；如仍需调整可直接在下方修改。"
  elseif doubaoStatus == "pending" then
    notice = "Mac 豆包尚未跑完这句，可点「立即豆包重听对照」或稍等几秒刷新。"
  else
    notice = "暂无自动候选，可直接修改文本后点「学习当前修改」。"
  end
end

local function submitCorrectionItem(orig, rev, wrong, right, force, source)
  if orig == "" or rev == "" or orig == rev then
    notice = "文本未变化，未提交学习。"
    return
  end
  local payload = {
    original = orig,
    revised = rev,
    utterance_id = matchedUtteranceId,
    app_id = "cyime-android",
    source = source or "cyime-lua-tool",
    confirm = true,
    force = force and true or false,
  }
  if trim(wrong) ~= "" and trim(right) ~= "" then
    payload.wrong = trim(wrong)
    payload.right = trim(right)
  end
  local data, err = postJson("/v1/corrections", payload, QUICK_TIMEOUT_MS)
  if err then
    notice = err
    return
  end
  if type(data.learned) == "table" then
    notice = "已记住：" .. tostring(data.learned.original) .. " → " .. tostring(data.learned.replacement)
  else
    notice = "已记录对照（当前片段未生成自动替换规则）。"
  end
end

local function buildUi()
  local ui = {}
  if trim(originalText) == "" then
    ui[#ui + 1] = { type = "section", label = "暂无待纠错文本" }
    ui[#ui + 1] = {
      type = "text",
      value = "先语音输入或选中错词后再点「语音纠错」，面板会自动给出豆包/词库候选。",
      style = "caption",
    }
    ui[#ui + 1] = { type = "button", key = "host:settings", label = "设置" }
    return ui
  end

  ui[#ui + 1] = { type = "section", label = "点上方候选直接替换（必要时可下方微调）" }
  ui[#ui + 1] = { type = "textarea", key = "host:edit", value = revisedText }
  if notice ~= "" then
    ui[#ui + 1] = { type = "text", value = notice, style = "caption" }
  end
  ui[#ui + 1] = { type = "divider" }
  if doubaoStatus == "pending" or doubaoStatus == "doubao_busy" then
    ui[#ui + 1] = { type = "button", key = "doubao_now", label = "立即豆包重听对照" }
  else
    ui[#ui + 1] = { type = "button", key = "refresh_cand", label = "刷新纠错候选" }
  end
  if trim(revisedText) ~= "" and trim(revisedText) ~= trim(originalText) then
    ui[#ui + 1] = { type = "button", key = "learn_manual", label = "学习当前修改" }
  end
  ui[#ui + 1] = { type = "button", key = "host:settings", label = "设置" }
  return ui
end

function plugin.getPanelState(inputText)
  local incoming = trim(inputText or "")
  if incoming ~= "" then
    if incoming ~= originalText then
      originalText = incoming
      revisedText = incoming
      candidates = {}
      matchedUtteranceId = ""
      doubaoStatus = ""
      lastFetchedKey = ""
      notice = ""
    end
  elseif awaitingRefresh then
    awaitingRefresh = false
  elseif lastCommitted ~= "" then
    if lastCommitted ~= originalText then
      originalText = lastCommitted
      revisedText = lastCommitted
      candidates = {}
      matchedUtteranceId = ""
      doubaoStatus = ""
      lastFetchedKey = ""
      notice = ""
    end
  else
    originalText = ""
    revisedText = ""
    candidates = {}
    matchedUtteranceId = ""
    doubaoStatus = ""
    lastFetchedKey = ""
    notice = ""
  end

  if originalText ~= "" and lastFetchedKey ~= originalText then
    lastFetchedKey = originalText
    fetchInstantCandidates(false)
  end

  local items = {}
  for i, cand in ipairs(candidates) do
    items[#items + 1] = { id = "cand:" .. tostring(i), text = cand.revised }
  end
  if trim(revisedText) ~= "" and trim(revisedText) ~= trim(originalText) then
    items[#items + 1] = { id = "revised", text = revisedText }
  end

  return {
    inputText = revisedText,
    items = items,
    loading = false,
    ui = buildUi(),
  }
end

function plugin.onPanelInput(text)
  local updated = text or ""
  if trim(updated) ~= "" then
    revisedText = updated
  end
  awaitingRefresh = true
end

function plugin.onPanelAction(actionId)
  if actionId == "doubao_now" then
    fetchInstantCandidates(true)
  elseif actionId == "refresh_cand" then
    fetchInstantCandidates(false)
  elseif actionId == "learn_manual" then
    submitCorrectionItem(trim(originalText), trim(revisedText), "", "", true, "cyime-lua-tool")
  end
  awaitingRefresh = true
end

function plugin.onPanelItemClick(itemId)
  local idx = tonumber((itemId or ""):match("^cand:(%d+)$") or "")
  local orig = trim(originalText)
  if idx and candidates[idx] and orig ~= "" then
    local cand = candidates[idx]
    revisedText = cand.revised
    pcall(submitCorrectionItem, orig, cand.revised, cand.wrong, cand.right, true, "cyime-lua-doubao")
  elseif itemId == "revised" and orig ~= "" and trim(revisedText) ~= orig then
    pcall(submitCorrectionItem, orig, trim(revisedText), "", "", false, "cyime-lua-tool")
  end
  originalText = ""
  revisedText = ""
  lastFetchedKey = ""
  matchedUtteranceId = ""
  doubaoStatus = ""
  candidates = {}
end

function plugin.testConnection()
  local base = baseUrl()
  if base == "" then
    return "请先填写服务端地址"
  end
  local resp = host.http.request("GET", base .. "/healthz", authHeaders(), nil, 5000)
  if not resp then
    return host.http.lastError() or "无法连接服务端"
  end
  if resp.status ~= 200 then
    return "HTTP " .. tostring(resp.status)
  end
  local data = host.json.decode(resp.text or "")
  if not data or not data.ok then
    return "服务端响应格式异常"
  end
  return nil
end

return plugin
