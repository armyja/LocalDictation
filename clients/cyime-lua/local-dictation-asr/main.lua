-- LocalDictation CyIME 个人语音识别插件（原生 Lua 流式 ASR 插件，无需修改 CyIME APK）
-- 通过 CyIME 原生 host.ws WebSocket 实时推流 16kHz 单声道 PCM16LE 音频，
-- 边说话边通过 host.asr.emitPartial 上屏临时预览，松手发送 finish 后出最终稿。

local plugin = {}

local KEY_SERVER_URL = "serverUrl"
local KEY_API_KEY = "apiKey"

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

local function baseUrl()
  local raw = trim(host.config.get(KEY_SERVER_URL) or "")
  return (raw:gsub("/+$", ""))
end

local function wsUrl(languageId)
  local httpBase = baseUrl()
  local wsBase = httpBase:gsub("^https://", "wss://"):gsub("^http://", "ws://")
  local lang = trim(languageId or "zh")
  if lang == "" then lang = "zh" end
  return wsBase .. "/v1/audio/stream?app_id=cyime-android&language=" .. lang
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
  return {
    {
      type = "text",
      key = KEY_SERVER_URL,
      label = "服务端地址",
      placeholder = "http://home-server.local:8765",
      helpText = "填写运行 local_dictation serve 的地址。",
      required = true,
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
        host.asr.emitPartial(msg.text)
      elseif msg.type == "final" and type(msg.text) == "string" then
        active = false
        wsOpen = false
        host.asr.emitFinal(msg.text)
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
