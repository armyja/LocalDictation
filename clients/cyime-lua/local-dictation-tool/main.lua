-- LocalDictation CyIME 纠错助手（原生 Lua Tool 插件，无需修改 CyIME APK）
-- 打开面板时自动向 LocalDictation 服务端请求本地拼音候选；
-- 候选默认只改本次，用户显式开启后才记入个人词库。

local plugin = {}

local KEY_SERVER_URL = "serverUrl"
local KEY_SERVER_PROFILES = "serverProfiles"
local KEY_ACTIVE_SERVER = "activeServer"
local KEY_API_KEY = "apiKey"
local QUICK_TIMEOUT_MS = 4000

local lastCommitted = ""
local lastPhraseCommitted = ""
local recentCommitted = {}
local shortBuffer = ""
local shortBufferAt = 0
local originalText = ""
local revisedText = ""
local lastFetchedKey = ""
local matchedUtteranceId = ""
local doubaoStatus = ""
local matchStatus = ""
local candidates = {}
local notice = ""
local awaitingRefresh = false
local rememberCandidate = false
local reviewState = nil
local panelTab = "review"
local reviewLoaded = false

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

local function requestJson(method, path, payload, timeoutMs)
  local base = baseUrl()
  if base == "" then
    return nil, "请先在插件设置中填写 LocalDictation 服务地址"
  end
  local body = nil
  if payload ~= nil then
    local encoded = host.json.encode(payload)
    if not encoded then
      return nil, "JSON 编码失败"
    end
    body = host.bin.utf8(encoded)
  end
  local resp = host.http.request(method, base .. path, authHeaders(), body, timeoutMs or QUICK_TIMEOUT_MS)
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

local function postJson(path, payload, timeoutMs)
  return requestJson("POST", path, payload, timeoutMs)
end

local function getJson(path, timeoutMs)
  return requestJson("GET", path, nil, timeoutMs)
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

local function pushRecentCommitted(text)
  if text == "" then return end
  local updated = { text }
  for _, item in ipairs(recentCommitted) do
    if item ~= text and #updated < 3 then
      updated[#updated + 1] = item
    end
  end
  recentCommitted = updated
end

local function shortLabel(text, maxRunes)
  local out = {}
  local count = 0
  for ch in text:gmatch("[%z\1-\127\194-\244][\128-\191]*") do
    count = count + 1
    if count > maxRunes then
      return table.concat(out) .. "…"
    end
    out[count] = ch
  end
  return text
end

local function runeCount(text)
  local count = 0
  for _ in text:gmatch("[%z\1-\127\194-\244][\128-\191]*") do
    count = count + 1
  end
  return count
end

local CJK_PUNCT = {
  ["。"] = true, ["，"] = true, ["！"] = true, ["？"] = true,
  ["；"] = true, ["："] = true, ["、"] = true, ["“"] = true,
  ["”"] = true, ["‘"] = true, ["’"] = true, ["（"] = true,
  ["）"] = true, ["【"] = true, ["】"] = true, ["《"] = true,
  ["》"] = true, ["…"] = true, ["—"] = true, ["·"] = true,
}

local function isSingleCjkChar(text)
  return runeCount(text) == 1 and #text >= 3 and not CJK_PUNCT[text]
end

local function nowSeconds()
  if type(host) == "table" and type(host.crypto) == "table" and type(host.crypto.epochSeconds) == "function" then
    local ok, sec = pcall(host.crypto.epochSeconds)
    if ok and type(sec) == "number" then
      return sec
    end
  end
  return nil
end

local function handleTextCommitted(payload)
  if payload.is_paste then
    return
  end
  local committed = trim(payload.committed_text or "")
  if committed == "" then
    return
  end
  local previous = lastPhraseCommitted ~= "" and lastPhraseCommitted or lastCommitted
  lastCommitted = committed
  pushRecentCommitted(committed)

  local now = nowSeconds()
  local single = runeCount(committed) == 1
  local targets = {}
  if single then
    local withinWindow = now == nil or shortBufferAt == 0 or (now - shortBufferAt <= 4)
    if withinWindow and shortBuffer ~= "" then
      shortBuffer = shortBuffer .. committed
    else
      shortBuffer = committed
    end
    shortBufferAt = now or 0
    if runeCount(shortBuffer) >= 2 and runeCount(shortBuffer) <= 12 then
      targets[#targets + 1] = shortBuffer
    end
    if isSingleCjkChar(committed) then
      targets[#targets + 1] = committed
    end
    if #targets == 0 then
      return
    end
  else
    if runeCount(committed) >= 3 then
      lastPhraseCommitted = committed
    end
    shortBuffer = ""
    shortBufferAt = 0
    if runeCount(committed) >= 2 and runeCount(committed) <= 24 then
      targets[#targets + 1] = committed
    end
  end

  if baseUrl() ~= "" then
    for _, observeTarget in ipairs(targets) do
      local ok, data = pcall(postJson, "/v1/observe-commit", {
        committed_text = observeTarget,
        previous_text = previous ~= observeTarget and previous or "",
        app_id = "cyime-android",
      }, 1200)
      if ok and type(data) == "table" and type(data.learned_hotword) == "table" then
        shortBuffer = ""
        shortBufferAt = 0
        break
      end
    end
  end
end

function plugin.onPluginEvent(eventType, payload)
  if eventType == "text_committed" and type(payload) == "table" then
    pcall(handleTextCommitted, payload)
  end
end

local function fetchInstantCandidates()
  candidates = {}
  local target = trim(revisedText ~= "" and revisedText or originalText)
  if target == "" then
    return
  end
  local timeoutMs = QUICK_TIMEOUT_MS
  local recentVoice = lastPhraseCommitted ~= target and lastPhraseCommitted
    or (lastCommitted ~= target and lastCommitted or "")
  local data, err = postJson("/v1/instant-candidates", {
    text = target,
    context = recentVoice,
    recent_voice = recentVoice,
    app_id = "cyime-android",
    utterance_id = matchedUtteranceId,
    run_doubao = false,
    run_wiki = false,
  }, timeoutMs)
  if err then
    notice = err
    return
  end

  matchedUtteranceId = trim(data.utterance_id or "")
  doubaoStatus = trim(data.doubao_status or "")
  matchStatus = trim(data.match_status or "")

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

  if type(data.undone_rule) == "table" and trim(data.undone_rule.original or "") ~= "" then
    notice = "已撤销自动规则：" .. trim(data.undone_rule.original or "") ..
      " → " .. trim(data.undone_rule.replacement or "")
  elseif type(data.promoted_from_field_edit) == "table" and trim(data.promoted_from_field_edit.replacement or "") ~= "" then
    notice = "已自动学会：" .. trim(data.promoted_from_field_edit.original or "") ..
      " → " .. trim(data.promoted_from_field_edit.replacement or "")
  elseif type(data.learned_from_field_edit) == "table" and trim(data.learned_from_field_edit.term or "") ~= "" then
    notice = "已从当前文本学入：" .. trim(data.learned_from_field_edit.alias or "") ..
      " → " .. trim(data.learned_from_field_edit.term or "")
  elseif #candidates > 0 then
    local top = candidates[1]
    if top.wrong ~= "" and top.right ~= "" then
      notice = "当前框有纠错候选：" .. top.wrong .. " → " .. top.right .. "（点上方直接替换）"
    end
  end
end

local function fetchReviewState()
  local data, err = getJson("/v1/lexicon/review", QUICK_TIMEOUT_MS)
  if err then
    if notice == "" then notice = err end
    return
  end
  reviewState = data
  reviewLoaded = true
end

local function sourceLabel(src)
  if src == "cyime-commit-watch" then return "键盘改字" end
  if src == "cyime-field-edit" then return "整框对照" end
  if src == "doubao-mac" then return "闲时对照" end
  if src == "cyime-review" then return "审核确认" end
  if src == "cyime-lua-tool" or src == "cyime-lua-phonetic" or src == "manual" then return "手动记住" end
  return src ~= "" and src or "学习"
end

local function runReviewAction(payload)
  local data, err = postJson("/v1/lexicon/review", payload, QUICK_TIMEOUT_MS)
  if err then
    notice = err
    return
  end
  reviewState = data
  reviewLoaded = true
  notice = trim(data.message or "已更新词库")
  if trim(originalText) ~= "" then
    fetchInstantCandidates()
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
  if notice ~= "" then
    ui[#ui + 1] = { type = "text", value = notice, style = "caption" }
  end

  local stats = (type(reviewState) == "table" and type(reviewState.stats) == "table") and reviewState.stats or {}
  ui[#ui + 1] = { type = "metric", label = "待审热词", value = tostring(stats.pending_count or 0), unit = "条" }
  ui[#ui + 1] = { type = "metric", label = "自动规则", value = tostring(stats.rules_count or 0), unit = "条" }
  ui[#ui + 1] = { type = "metric", label = "全部沉淀", value = tostring(stats.hotwords_count or 0), unit = "条" }

  ui[#ui + 1] = {
    type = "button",
    key = "tab_review",
    label = (panelTab == "review" and "• " or "") .. "静默学习审核",
  }
  ui[#ui + 1] = {
    type = "button",
    key = "tab_archive",
    label = (panelTab == "archive" and "• " or "") .. "历史沉淀",
  }
  ui[#ui + 1] = { type = "button", key = "refresh_all", label = "刷新" }
  ui[#ui + 1] = { type = "button", key = "host:settings", label = "设置" }

  if type(reviewState) ~= "table" then
    ui[#ui + 1] = { type = "text", value = "正在连接服务端获取学习记录… 点「设置」可检查地址与密钥。", style = "caption" }
    return ui
  end

  if panelTab == "archive" then
    local archive = type(reviewState.archive) == "table" and reviewState.archive or {}
    ui[#ui + 1] = { type = "section", label = "历史沉淀词库（按最近使用）" }
    if #archive == 0 then
      ui[#ui + 1] = { type = "text", value = "暂无已沉淀词条。", style = "caption" }
      return ui
    end
    local limit = math.min(#archive, 14)
    for i = 1, limit do
      local item = archive[i]
      local term = trim(item.term or "")
      local alias = trim(item.alias or "")
      local head = (alias ~= "" and alias ~= term) and (alias .. " → " .. term) or term
      local kind = item.is_rule and "自动规则" or "热词"
      ui[#ui + 1] = {
        type = "text",
        value = head .. "（" .. kind .. " · " .. tostring(item.frequency or 1) .. "次 · " .. sourceLabel(item.source or "") .. "）",
      }
      if not item.is_rule and alias ~= "" and alias ~= term then
        ui[#ui + 1] = { type = "button", key = "arch_approve:" .. tostring(i), label = "✓ 升规则" }
      end
      ui[#ui + 1] = { type = "button", key = "arch_reject:" .. tostring(i), label = "✕ 删掉" }
    end
    return ui
  end

  local pending = type(reviewState.pending) == "table" and reviewState.pending or {}
  local rules = type(reviewState.rules) == "table" and reviewState.rules or {}
  ui[#ui + 1] = { type = "section", label = "待二次审核（✓ 升为自动 / ✕ 删误判）" }
  if #pending == 0 then
    ui[#ui + 1] = {
      type = "text",
      value = "暂无待审热词；平时语音后改字会自动收集到这里。",
      style = "caption",
    }
  else
    local limit = math.min(#pending, 7)
    for i = 1, limit do
      local item = pending[i]
      local term = trim(item.term or "")
      local alias = trim(item.alias or "")
      local head = (alias ~= "" and alias ~= term) and (alias .. " → " .. term) or term
      ui[#ui + 1] = {
        type = "text",
        value = head .. "（" .. tostring(item.frequency or 1) .. "次 · " .. sourceLabel(item.source or "") .. "）",
      }
      if item.can_promote then
        ui[#ui + 1] = { type = "button", key = "approve:" .. tostring(i), label = "✓ 升为自动" }
      end
      ui[#ui + 1] = { type = "button", key = "reject:" .. tostring(i), label = "✕ 删掉" }
    end
  end

  ui[#ui + 1] = { type = "divider" }
  ui[#ui + 1] = { type = "section", label = "已生效自动规则（" .. tostring(stats.rules_count or #rules) .. " 条）" }
  if #rules == 0 then
    ui[#ui + 1] = { type = "text", value = "暂无自动替换规则。", style = "caption" }
  else
    local limit = math.min(#rules, 7)
    for i = 1, limit do
      local rule = rules[i]
      ui[#ui + 1] = {
        type = "text",
        value = trim(rule.original or "") .. " → " .. trim(rule.replacement or "") ..
          "（" .. tostring(rule.frequency or 1) .. "次）",
      }
      ui[#ui + 1] = { type = "button", key = "undo:" .. tostring(i), label = "✕ 撤销" }
    end
  end
  return ui
end

function plugin.getPanelState(inputText)
  local incoming = trim(inputText or "")
  local freshOpen = not awaitingRefresh
  awaitingRefresh = false
  if incoming ~= "" then
    if incoming ~= originalText then
      originalText = incoming
      revisedText = incoming
      candidates = {}
      matchedUtteranceId = ""
      doubaoStatus = ""
      matchStatus = ""
      lastFetchedKey = ""
      notice = ""
    end
  else
    originalText = ""
    revisedText = ""
    candidates = {}
    matchedUtteranceId = ""
    doubaoStatus = ""
    matchStatus = ""
    lastFetchedKey = ""
    if freshOpen then
      notice = ""
    end
  end

  if originalText ~= "" and lastFetchedKey ~= originalText then
    lastFetchedKey = originalText
    fetchInstantCandidates()
    freshOpen = true
  end
  if freshOpen or not reviewLoaded then
    fetchReviewState()
  end

  local items = {}
  for i, cand in ipairs(candidates) do
    items[#items + 1] = { id = "cand:" .. tostring(i), text = cand.revised }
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
  actionId = actionId or ""
  local pending = (type(reviewState) == "table" and type(reviewState.pending) == "table") and reviewState.pending or {}
  local rules = (type(reviewState) == "table" and type(reviewState.rules) == "table") and reviewState.rules or {}
  local archive = (type(reviewState) == "table" and type(reviewState.archive) == "table") and reviewState.archive or {}

  if actionId == "tab_review" then
    panelTab = "review"
    if not reviewLoaded then fetchReviewState() end
  elseif actionId == "tab_archive" then
    panelTab = "archive"
    if not reviewLoaded then fetchReviewState() end
  elseif actionId == "refresh_all" then
    if trim(originalText) ~= "" then
      fetchInstantCandidates()
    end
    fetchReviewState()
  elseif actionId:match("^approve:(%d+)$") then
    local idx = tonumber(actionId:match("^approve:(%d+)$"))
    local item = idx and pending[idx]
    if item then
      runReviewAction({ action = "approve", term = item.term, alias = item.alias, app_id = "cyime-android" })
    end
  elseif actionId:match("^reject:(%d+)$") then
    local idx = tonumber(actionId:match("^reject:(%d+)$"))
    local item = idx and pending[idx]
    if item then
      runReviewAction({ action = "reject", term = item.term, alias = item.alias, app_id = "cyime-android" })
    end
  elseif actionId:match("^undo:(%d+)$") then
    local idx = tonumber(actionId:match("^undo:(%d+)$"))
    local rule = idx and rules[idx]
    if rule then
      runReviewAction({ action = "undo", original = rule.original, replacement = rule.replacement, app_id = "cyime-android" })
    end
  elseif actionId:match("^arch_approve:(%d+)$") then
    local idx = tonumber(actionId:match("^arch_approve:(%d+)$"))
    local item = idx and archive[idx]
    if item then
      runReviewAction({ action = "approve", term = item.term, alias = item.alias, app_id = "cyime-android" })
    end
  elseif actionId:match("^arch_reject:(%d+)$") then
    local idx = tonumber(actionId:match("^arch_reject:(%d+)$"))
    local item = idx and archive[idx]
    if item then
      runReviewAction({ action = "reject", term = item.term, alias = item.alias, app_id = "cyime-android" })
    end
  end
  awaitingRefresh = true
end

function plugin.onPanelItemClick(itemId)
  local idx = tonumber((itemId or ""):match("^cand:(%d+)$") or "")
  local orig = trim(originalText)
  if idx and candidates[idx] and orig ~= "" then
    local cand = candidates[idx]
    revisedText = cand.revised
    if rememberCandidate then
      pcall(submitCorrectionItem, orig, cand.revised, cand.wrong, cand.right, true, "cyime-lua-phonetic")
    end
  elseif itemId == "revised" and orig ~= "" and trim(revisedText) ~= orig then
    pcall(submitCorrectionItem, orig, trim(revisedText), "", "", false, "cyime-lua-tool")
  end
  originalText = ""
  revisedText = ""
  lastFetchedKey = ""
  matchedUtteranceId = ""
  doubaoStatus = ""
  matchStatus = ""
  rememberCandidate = false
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
