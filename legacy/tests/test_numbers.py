import unittest

from local_dictation.numbers import to_arabic


class ArabicTests(unittest.TestCase):
    def check(self, spoken, written):
        self.assertEqual(to_arabic(spoken), written)

    def test_whole_numbers(self):
        self.check("一百零三", "103")
        self.check("三千五百", "3500")
        self.check("还有十五个文件", "还有15个文件")
        self.check("十二", "12")

    def test_large_numbers_keep_the_unit_people_use(self):
        self.check("三千五百万元", "3500万元")
        self.check("十二亿", "12亿")
        self.check("一万二千元", "12000元")
        self.check("一万", "10000")
        self.check("十万", "10万")
        self.check("一亿", "1亿")

    def test_percentages(self):
        self.check("百分之七十六", "76%")
        self.check("百分之百", "100%")
        self.check("增长了百分之七十六点五", "增长了76.5%")

    def test_addresses_and_decimals(self):
        self.check("一九二点一六八点一点一", "192.168.1.1")
        self.check("二十六点五度", "26.5度")
        self.check("一点五倍", "1.5倍")
        self.check("三点五", "3.5")
        self.check("一点五", "1.5")

    def test_clock_times(self):
        self.check("下午三点半开会", "下午3点半开会")
        self.check("明天九点钟", "明天9点钟")
        self.check("十点整出发", "10点整出发")

    def test_dates(self):
        self.check("二〇二六年十月三号", "2026年10月3号")

    def test_one_read_as_yao_and_zero_as_dong(self):
        self.check("我的手机号是幺三八零零幺三八零零零", "我的手机号是13800138000")
        self.check("服务器地址是幺九二点幺六八点幺点幺", "服务器地址是192.168.1.1")
        self.check("工号是幺零零八六", "工号是10086")
        self.check("幺点五倍", "1.5倍")
        self.check("洞幺", "01")

    def test_digits_the_model_spaced_out(self):
        self.check("三 四 五 六 九", "34569")
        self.check("三四 五六 九", "34569")
        self.check("验证码是 三 四 五 六 九", "验证码是 34569")
        self.check("幺 九 二 点 幺 六 八 点 幺 点 幺", "192.168.1.1")
        self.check("一 二", "一 二")
        self.check("百 度 一 下", "百 度 一 下")

    def test_trailing_single_digit_stays_chinese(self):
        self.check("一共五", "一共五")
        self.check("第 三 个", "第 三 个")
        self.check("还有三", "还有三")

    def test_words_with_yao_or_dong_are_left_alone(self):
        for text in ("黑洞洞的天", "山洞里", "幺妹来了", "漏洞百出"):
            self.check(text, text)

    def test_spelled_room_numbers(self):
        self.check("房间号是三零五", "房间号是305")
        self.check("一五一十说清楚", "一五一十说清楚")
        self.check("三三两两的人", "三三两两的人")
        self.check("一二线城市的差别", "一二线城市的差别")

    def test_phone_numbers(self):
        self.check("一三八〇〇一三八〇〇〇", "13800138000")

    def test_words_that_only_look_like_numbers(self):
        for text in ("十分重要", "千万小心", "万一失败", "十全十美", "两个人",
                     "一点事", "一点零碎", "三分之二的进度", "百八十块", "三三两两"):
            self.check(text, text)

    def test_operators_are_opt_in(self):
        self.assertEqual(to_arabic("一百加三等于一百零三"), "100加三等于103")
        self.assertEqual(to_arabic("一百加三等于一百零三", operators=True), "100+3=103")

    def test_expressions(self):
        math = ["三乘二等于六", "十除以二等于五", "一百加上三十", "二十三减七不等于十六"]
        written = ["3×2=6", "10÷2=5", "100+30", "23-7≠16"]
        for spoken, expected in zip(math, written, strict=True):
            self.assertEqual(to_arabic(spoken, operators=True), expected)

    def test_operator_needs_numbers_on_both_sides(self):
        self.assertEqual(to_arabic("减去十二", operators=True), "减去12")
        self.assertEqual(to_arabic("三个人加两个人", operators=True), "三个人加两个人")
        self.assertEqual(to_arabic("我加上一句", operators=True), "我加上一句")

    def test_approximate_chinese_numerals_and_code_switch_percent(self):
        for text in ("几十个人", "好几十个", "跑十几秒", "二十几岁", "一百多位", "一千多块", "三百来人", "十余年", "十多万"):
            self.check(text, text)
        self.assertEqual(to_arabic("百分之九十九 percent"), "99%")
        self.assertEqual(to_arabic("百分之九十九 percent 的几率"), "99% 的几率")
        self.assertEqual(to_arabic("百分之九十九点五percent"), "99.5%")

    def test_empty_text(self):
        self.assertEqual(to_arabic(""), "")
        self.assertEqual(to_arabic("hello", operators=True), "hello")


if __name__ == "__main__":
    unittest.main()
