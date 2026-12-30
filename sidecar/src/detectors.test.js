/**
 * sidecar/src/detectors.test.js
 *
 * 验证码/人机风控检测器的离线文本用例（node src/detectors.test.js）。
 * 不访问真实豆包页面；页面级构造成真实风控页无法可靠复现，按 B8 记录跳过原因。
 */

'use strict';

const assert = require('assert');
const { isCaptchaText, isCaptchaFrameSrc, isQuotaExhaustedText } = require('./detectors');

let passed = 0;
let failed = 0;

function test(name, fn) {
    try {
        fn();
        passed += 1;
        console.log(`  ✓ ${name}`);
    } catch (err) {
        failed += 1;
        console.log(`  ✗ ${name}: ${err.message}`);
    }
}

console.log('验证码/人机风控检测用例：');

const CAPTCHA_CASES = [
    '请完成下列验证后继续访问',
    '请完成以下验证',
    '请完成验证',
    '拖动滑块至虚线位置',
    '滑动拼图完成上方拼图',
    '滑动条验证',
    '滑动验证',
    '人机验证中，请稍候',
    '安全验证：为确认是您本人操作',
    '人脸验证失败，请重试',
    '访问过于频繁，请稍后再试',
    '访问频繁，请稍后再试',
    '操作过于频繁，请稍后再试',
    '操作频繁',
    'not a robot',
    'Please complete the CAPTCHA to continue',
];

for (const sample of CAPTCHA_CASES) {
    test(`命中验证码：「${sample}」`, () => {
        assert.strictEqual(isCaptchaText(sample), true);
    });
}

const NORMAL_CASES = [
    '有什么我能帮你的吗？',
    '扫码登录 手机号登录 验证码登录 立即登录', // 登录页：由 login_required 处理，不应判为验证码
    '验证码登录',
    '手机验证码登录',
    '奶瓶清洗收纳盒小红书配图设计',
    '这段文案里没有出现风控特征：春天到了',
    '',
    'valid: 页面加载完成的正常聊天记录',
];

for (const sample of NORMAL_CASES) {
    test(`不误判：「${sample}」`, () => {
        assert.strictEqual(isCaptchaText(sample), false);
    });
}

console.log('\n真实风控验证码 iframe 特征用例（跨域 iframe，正文读不到文案）：');

test('命中字节验证中心 iframe：verifycenter/captcha', () => {
    assert.strictEqual(
        isCaptchaFrameSrc('https://rmc.bytedance.com/verifycenter/captcha/v2?from=iframe&fp=verify_x&verify_scene=doubao_message_web'),
        true
    );
});
test('命中字节验证中心域名：rmc.bytedance.com/verifycenter', () => {
    assert.strictEqual(isCaptchaFrameSrc('https://rmc.bytedance.com/verifycenter/other'), true);
});
test('命中 verify.zijieapi.com', () => {
    assert.strictEqual(isCaptchaFrameSrc('https://verify.zijieapi.com/captcha'), true);
});
test('不误判普通 iframe（空白/广告/视频）', () => {
    assert.strictEqual(isCaptchaFrameSrc(''), false);
    assert.strictEqual(isCaptchaFrameSrc('https://www.doubao.com/ads/frame'), false);
    assert.strictEqual(isCaptchaFrameSrc(null), false);
});

console.log('\n生图额度用完检测用例：');

const QUOTA_CASES = [
    '今日图片生成免费额度已用完。开通订阅畅享更多额度。',
    '图片生成免费额度已用完',
    '今日免费额度已用完，明天再来吧',
    '免费额度已用完，可开通订阅获取更多额度',
];

for (const sample of QUOTA_CASES) {
    test(`命中额度用完：「${sample}」`, () => {
        assert.strictEqual(isQuotaExhaustedText(sample), true);
    });
}

const QUOTA_NORMAL_CASES = [
    '有什么我能帮你的吗？',
    '帮我写一段关于额度的提示词：预算有限',
    '额度还剩余 5 次',
    '免费额度已用完', // 没有图片生成/订阅旁证：不判定，避免命中用户自己的文案
    '开通订阅畅享更多额度', // 没有「免费额度已用完」：不判定
    '',
];

for (const sample of QUOTA_NORMAL_CASES) {
    test(`不误判额度：「${sample}」`, () => {
        assert.strictEqual(isQuotaExhaustedText(sample), false);
    });
}

console.log(`\n通过 ${passed}，失败 ${failed}`);
process.exit(failed === 0 ? 0 : 1);
