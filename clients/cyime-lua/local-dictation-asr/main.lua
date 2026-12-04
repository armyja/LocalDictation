-- LocalDictation CyIME 个人语音识别插件（原生 Lua 流式 ASR 插件，无需修改 CyIME APK）
-- 通过 CyIME 原生 host.ws WebSocket 实时推流 16kHz 单声道 PCM16LE 音频，
-- 边说话边通过 host.asr.emitPartial 上屏临时预览，松手发送 finish 后出最终稿。

local plugin = {}

local KEY_SERVER_URL = "serverUrl"
local KEY_SERVER_PROFILES = "serverProfiles"
local KEY_ACTIVE_SERVER = "activeServer"
local KEY_API_KEY = "apiKey"
local KEY_JOIN_SPACED_UPPERCASE = "joinSpacedUppercase"
local KEY_HOTWORD_MODE = "hotwordMode"

local STATE_IDLE = 0
local STATE_LISTENING = 1
local STATE_PROCESSING = 2
local STATE_ERROR = 3

local active = false
local wsOpen = false
local pendingFinish = false
local prebuffer = {}

local function trim(s)
  return (s or ""):match("^%s*(.-)%s*$")
end

local function isAsciiWord(ch)
  return ch ~= "" and ch:match("^[A-Za-z0-9_]$") ~= nil
end

local function isUppercase(ch)
  return ch ~= "" and ch:match("^[A-Z]$") ~= nil
end

local function joinSpacedUppercase(text)
  local enabled = host.config.get(KEY_JOIN_SPACED_UPPERCASE)
  if enabled == "false" or enabled == "0" then return text end

  local output = {}
  local i, copied = 1, 1
  while i <= #text do
    local current = text:sub(i, i)
    local previous = i > 1 and text:sub(i - 1, i - 1) or ""
    if isUppercase(current) and not isAsciiWord(previous) then
      local j = i + 1
      local letters = { current }
      while j <= #text do
        local nextLetter = j
        while text:sub(nextLetter, nextLetter) == " " or text:sub(nextLetter, nextLetter) == "\t" do
          nextLetter = nextLetter + 1
        end
        if nextLetter > j and isUppercase(text:sub(nextLetter, nextLetter)) then
          letters[#letters + 1] = text:sub(nextLetter, nextLetter)
          j = nextLetter + 1
        else
          break
        end
      end

      if #letters >= 2 then
        local nextChar = text:sub(j, j)
        local afterSpaces = j
        while text:sub(afterSpaces, afterSpaces) == " " or text:sub(afterSpaces, afterSpaces) == "\t" do
          afterSpaces = afterSpaces + 1
        end
        local hasFollowingWord = isAsciiWord(nextChar) or
          (afterSpaces > j and text:sub(afterSpaces, afterSpaces):match("^[A-Za-z]$") ~= nil)
        if not hasFollowingWord then
          output[#output + 1] = text:sub(copied, i - 1)
          output[#output + 1] = table.concat(letters)
          copied = j
          i = j
        else
          i = i + 1
        end
      else
        i = i + 1
      end
    else
      i = i + 1
    end
  end
  output[#output + 1] = text:sub(copied)
  return table.concat(output)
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

local function wsUrl(languageId)
  local httpBase = baseUrl()
  local wsBase = httpBase:gsub("^https://", "wss://"):gsub("^http://", "ws://")
  local lang = trim(languageId or "zh")
  if lang == "" then lang = "zh" end
  local mode = trim(host.config.get(KEY_HOTWORD_MODE) or "default")
  local url = wsBase .. "/v1/audio/stream?app_id=cyime-android&language=" .. lang
  if mode == "code" then
    url = url .. "&mode=code"
  end
  return url
end

local function authHeaders()
  local headers = {
    ["Accept"] = "application/json",
  }
  local key = trim(host.config.get(KEY_API_KEY) or "")
  if key ~= "" then
    headers["Authorization"] = "Bearer " .. key
  end
  return headers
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
      type = "switch",
      key = KEY_JOIN_SPACED_UPPERCASE,
      label = "合并分开读的大写字母",
      defaultValue = "true",
      helpText = "例如 A B C D E F G → ABCDEFG；只合并独立大写字母串。",
    },
    {
      type = "select",
      key = KEY_HOTWORD_MODE,
      label = "词库热词偏好",
      defaultValue = "default",
      optionLabels = {
        default = "日常混合（默认）",
        code = "开发/英文术语优先",
      },
      helpText = "开启“开发/英文术语优先”会在流式识别时优先加权个人词库里的英文技术词。",
    },
    {
      type = "button",
      key = "testConnection",
      label = "测试连接",
    },
  }
end

function plugin.getOptions(key)
  if key == KEY_HOTWORD_MODE then
    return { "default", "code" }
  end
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

local function flushPrebuffer()
  if not wsOpen or #prebuffer == 0 then return end
  for i = 1, #prebuffer do
    host.ws.sendBinary(prebuffer[i])
  end
  prebuffer = {}
end

local function finishStream()
  if not wsOpen then
    pendingFinish = true
    return
  end
  flushPrebuffer()
  host.ws.sendText('{"type":"finish"}')
end

function plugin.start(languageId)
  if baseUrl() == "" then
    host.asr.emitError("请先配置 LocalDictation 服务端地址")
    return false
  end
  pcall(function() host.ws.close() end)
  active = true
  wsOpen = false
  pendingFinish = false
  prebuffer = {}

  local ok = host.ws.connect(wsUrl(languageId), authHeaders(), {
    onOpen = function()
      if not active then
        host.ws.close()
        return
      end
      wsOpen = true
      flushPrebuffer()
      if pendingFinish then
        pendingFinish = false
        finishStream()
      end
    end,
    onMessage = function(text)
      if not active then return end
      local msg = host.json.decode(text or "")
      if type(msg) ~= "table" then return end
      if msg.type == "partial" and type(msg.text) == "string" then
        host.asr.emitPartial(joinSpacedUppercase(msg.text))
      elseif msg.type == "final" and type(msg.text) == "string" then
        active = false
        wsOpen = false
        host.asr.emitFinal(joinSpacedUppercase(msg.text))
        host.asr.emitState(STATE_IDLE)
        pcall(function() host.ws.close() end)
      elseif msg.type == "error" then
        active = false
        wsOpen = false
        host.asr.emitError(tostring(msg.message or "服务端流式识别失败"))
        host.asr.emitState(STATE_ERROR)
        pcall(function() host.ws.close() end)
      end
    end,
    onError = function(message)
      if not active then return end
      active = false
      wsOpen = false
      host.asr.emitError(tostring(message or "WebSocket 连接失败"))
      host.asr.emitState(STATE_ERROR)
    end,
    onClose = function()
      if active and pendingFinish then
        active = false
        host.asr.emitError("连接提前关闭，未收到最终识别结果")
        host.asr.emitState(STATE_ERROR)
      end
      wsOpen = false
    end,
  })

  if not ok then
    active = false
    host.asr.emitError(host.ws.lastError() or "无法建立 WebSocket 连接")
    host.asr.emitState(STATE_ERROR)
    return false
  end

  host.asr.emitState(STATE_LISTENING)
  return true
end

function plugin.processAudioChunk(pcm)
  if not active or type(pcm) ~= "string" or #pcm == 0 then
    return
  end
  if wsOpen then
    host.ws.sendBinary(pcm)
  else
    prebuffer[#prebuffer + 1] = pcm
  end
end

function plugin.stop()
  if not active then
    host.asr.emitState(STATE_IDLE)
    return
  end
  host.asr.emitState(STATE_PROCESSING)
  finishStream()
end

function plugin.cancel()
  active = false
  wsOpen = false
  pendingFinish = false
  prebuffer = {}
  pcall(function() host.ws.close() end)
  host.asr.emitState(STATE_IDLE)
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
