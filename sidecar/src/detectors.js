/**
 * sidecar/src/detectors.js
 *
 * 页面文本检测器（离线可测）。
 * 只对页面可见文本做判断，不执行任何点击——检测到即由调用方暂停等待人工处理，
 * 绝不自动绕过（验证码/人机风控本身必须由人完成）。
 */

'use strict';

/**
 * 验证码 / 人机风控页的特征文本。
 * 设计约束：
 *   - 不能命中登录页的「验证码登录」字样（那是登录页，由 login_required 处理）；
 *   - 宁可漏报（走 prompt/submit 失败兜底 → needs_manual_intervention），不可误报（误暂停正常任务）；
 *   - 「请完成…验证」只允许中间夹中文字符，避免误配英文报错页。
 */
const CAPTCHA_MARKERS = /请完成[一-龥]{0,8}验证|拖动滑块|滑动(拼图|条|验证)|人机验证|安全验证|人脸验证|访问[一-龥]{0,8}频繁|操作[一-龥]{0,8}频繁|not a robot|captcha/i;

/** 正文中是否出现验证码/人机风控特征 */
function isCaptchaText(text) {
    return CAPTCHA_MARKERS.test(text || '');
}

/**
 * 真实豆包风控验证码页的 DOM 特征（跨域 iframe，正文 innerText 读不到任何文案）：
 *   风控时页面会出现 <div id="captcha_container" style="display:block"> 并内嵌
 *   <iframe src="https://rmc.bytedance.com/verifycenter/captcha/v2?...&verify_scene=doubao_message_web">；
 *   正常页面的 #captcha_container 存在但 display:none。
 */
const CAPTCHA_FRAME_SRC = /verifycenter\/captcha|rmc\.bytedance\.com\/verifycenter|verify\.zijieapi\.com/i;

/** iframe src 是否指向字节验证中心（风控验证码弹层） */
function isCaptchaFrameSrc(src) {
    return CAPTCHA_FRAME_SRC.test(src || '');
}

/**
 * 今日免费生图额度已用完的提示特征。
 * 豆包原文：「今日图片生成免费额度已用完。开通订阅畅享更多额度。」
 * 设计约束：宁可漏报（退化为等待超时），不可误报（误把正常生成判成额度用完）。
 *   - 必须出现「免费额度已用完」；
 *   - 单独出现该短语时还要求附近有订阅/更多额度类提示，避免命中用户自己写的提示词文本。
 */
const QUOTA_EXHAUSTED_MARKERS = /免费额度已用完/;
const QUOTA_EXHAUSTED_HINTS = /开通订阅|订阅畅享|升级(会员|订阅)|更多额度|额度已用完[。.，,]?\s*开通/;

/** 正文中是否出现「今日免费额度已用完」 */
function isQuotaExhaustedText(text) {
    const t = text || '';
    if (!QUOTA_EXHAUSTED_MARKERS.test(t)) return false;
    // 明确点名图片生成额度时直接判定；否则需要订阅/更多额度类旁证
    if (/图片生成免费额度已用完|今日免费额度已用完/.test(t)) return true;
    return QUOTA_EXHAUSTED_HINTS.test(t);
}

module.exports = { CAPTCHA_MARKERS, isCaptchaText, CAPTCHA_FRAME_SRC, isCaptchaFrameSrc, QUOTA_EXHAUSTED_MARKERS, isQuotaExhaustedText };
