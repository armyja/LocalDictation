"""Rebuild the small desktop retraction classifier. Stdlib only, no user data.

The slot grammar removes both values before scoring. Learn the distinction
between a live correction and discussion of a correction from its context.
Validation sentences live in a separate file and are never read here.
"""
import argparse
import json
import math
from pathlib import Path

OUT = Path(__file__).resolve().parents[1] / "apps/ld-windows/src/app/repair_weights.json"
# Authored Chinese contexts, not transcripts. Empty context is intentional.
LEFT = ("", "时间是", "我想", "请在", "提前到", "会议安排在", "今天", "明天上午",
        "咱们约在", "会议定在", "帮我安排", "汇款", "我出", "要付", "差旅费是", "总价",
        "这次预算", "费用合计", "把资料发给", "负责人是", "收件人是", "转给", "开会时间",
        "我们", "我", "提醒我", "改在", "一起", "安排在", "尽量", "付款", "快递交给")
RIGHT = ("", "。", "见", "开会", "到公司", "可以", "出发", "之前", "确认",
         "左右见面", "再来", "接人", "了", "支付", "寄出去", "，谢谢", "，麻烦了",
         "，明天再说", "，其他照旧", "等你", "以后", "，先这样", "一次付清", "进行讨论")
META_LEFT = ("你刚才说", "他刚才说", "原话是", "原句是", "原文写的是", "比如说",
             "举个例子", "他们说", "记录写着", "群里说", "这个例子里", "假如说",
             "屏幕显示", "他觉得", "小李认为", "系统识别成", "照着念", "测试句",
             "复述一下", "标题写着", "原始记录", "原来写着", "上面印着", "假设是",
             "他说", "重复一遍", "按原话记录", "引用如下", "书上说", "消息里说")
META_RIGHT = ("怎么理解", "这句话", "是例子", "是原话", "是病句", "是他写的",
              "也不对", "也错了", "都是错的", "都可以吗", "哪个对", "对不对",
              "对吗", "吗", "是否正确", "写错了吗", "是什么意思", "念一遍", "有问题",
              "也未必", "也不准确", "这几个字", "的说法", "这段话", "这句原文")
CUES = ("不对", "说错了", "口误", "更正一下", "重复")


def features(left, marker, right):
    terms = {"bias", "M" + marker}
    for side, s in (("L", left[-12:]), ("R", right[:12])):
        for n in (1, 2):
            terms.update(side + s[i:i+n] for i in range(len(s)-n+1))
    return sorted(terms)


def train():
    rows = []
    for i, left in enumerate(LEFT):
        for j, right in enumerate(RIGHT):
            cue = CUES[(i+j) % len(CUES)]
            rows.append((1., features(left, cue, right)))
            # Include matching neutral context on both sides. Quotation or
            # uncertainty can veto even very strong cues.
            rows.append((0., features(META_LEFT[(i+7*j) % len(META_LEFT)] + left, cue, right)))
            rows.append((0., features(left, cue, right + META_RIGHT[(j+3*i) % len(META_RIGHT)])))
    # Full-batch logistic regression. Fixed ordering and int16 export keep the
    # runtime reproducible without a tensor engine or training dependencies.
    keys = sorted({s for _, terms in rows for s in terms})
    index = {k: i for i, k in enumerate(keys)}
    data = [(y, [index[k] for k in terms]) for y, terms in rows]
    w = [0.] * len(keys)
    for epoch in range(450):
        g = [-.015 * x for x in w]
        for y, ids in data:
            z = sum(w[i] for i in ids)
            err = y - 1. / (1. + math.exp(-z))
            for i in ids:
                g[i] += err
        step = 0.012 / (1. + epoch / 200.)
        w = [x + step * d for x, d in zip(w, g)]
    weights = {s: round(v*1000) for s, v in zip(keys, w) if abs(v) >= .015}
    assert max(map(abs, weights.values())) < 32768
    print(f"synthetic_rows={len(rows)} features={len(weights)}")
    return (json.dumps(weights, ensure_ascii=False, indent=2) + "\n").encode("utf8")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--check", action="store_true")
    payload = train()
    if parser.parse_args().check:
        if payload != OUT.read_text(encoding="utf8").encode("utf8"):
            raise SystemExit("rebuild repair_weights.json")
    else:
        OUT.write_bytes(payload)
