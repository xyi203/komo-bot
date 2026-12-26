// 打包用的环境变量：从 process.env 理出签名与公证要不要做。

/**
 * GitHub Actions 里没配的 secret 传进来是空串，不是没设；electron-builder 只看「设没设」，会把空的 CSC_LINK
 * 当成相对路径去读，报 "… not a file"。所以签名与公证的变量是空串的一律去掉，当没设。
 */
export function signingEnv(source) {
  const env = Object.fromEntries(Object.entries(source).filter(([name, value]) => value !== "" || !/^(CSC|APPLE)_/.test(name)));
  const signing = Boolean(env.CSC_LINK || env.CSC_NAME);
  if (!signing) env.CSC_IDENTITY_AUTO_DISCOVERY = "false";
  const notarize =
    signing &&
    Boolean(
      (env.APPLE_ID && env.APPLE_APP_SPECIFIC_PASSWORD && env.APPLE_TEAM_ID) ||
        (env.APPLE_API_KEY && env.APPLE_API_KEY_ID && env.APPLE_API_ISSUER),
    );
  return { env, signing, notarize };
}
