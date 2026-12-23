/*
 * DBeaver - Universal Database Manager
 * Copyright (C) 2010-2026 DBeaver Corp and others
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */
import java.io.File;
import java.net.URL;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.HashMap;
import java.util.Map;
import javax.crypto.spec.PBEKeySpec;
import javax.crypto.spec.SecretKeySpec;

import org.eclipse.osgi.launch.Equinox;
import org.jkiss.dbeaver.model.impl.app.DefaultValueEncryptor;
import org.osgi.framework.Bundle;
import org.osgi.framework.BundleContext;

/**
 * Writes the fixtures with the classes of DBeaver and of the Equinox of a built product.
 * Arguments: the product's plugins directory and the output directory. Everything is synthetic.
 */
public class Record {
    public static void main(String[] args) throws Exception {
        credentials(Path.of(args[1], "credentials-config.json"));
        secureStorage(args[0], new File(args[1], "secure_storage"));
    }

    private static void credentials(Path file) throws Exception {
        // BaseProjectImpl.LOCAL_KEY_CACHE
        byte[] key = {-70, -69, 74, -97, 119, 74, -72, 83, -55, 108, 45, 101, 61, -2, 84, 74};
        String json = "{\"postgres-jdbc-1\":{\"#connection\":{\"user\":\"tester\",\"password\":\"test-пароль \\\"1\\\"\"},"
            + "\"network/ssh_tunnel\":{\"password\":\"test-ssh\"}},"
            + "\"profile:shared\":{\"network/socks_proxy/profile/shared\":{\"user\":\"proxy\",\"password\":\"test-proxy\"}}}";
        Files.write(file, new DefaultValueEncryptor(new SecretKeySpec(key, "AES"))
            .encryptValue(json.getBytes(StandardCharsets.UTF_8)));
    }

    private static void secureStorage(String plugins, File file) throws Exception {
        file.delete();
        Equinox framework = new Equinox(Map.of(
            "osgi.configuration.area", Files.createTempDirectory("osgi").toString(),
            "osgi.instance.area", Files.createTempDirectory("ws").toString()));
        framework.start();
        BundleContext context = framework.getBundleContext();
        Map<String, Bundle> bundles = new HashMap<>();
        for (String name : new String[] {"org.apache.felix.scr", "org.osgi.service.component", "org.osgi.util.promise",
            "org.osgi.util.function", "org.osgi.service.prefs", "org.eclipse.equinox.supplement", "org.eclipse.equinox.common",
            "org.eclipse.core.jobs", "org.eclipse.equinox.registry", "org.eclipse.equinox.preferences",
            "org.eclipse.core.contenttype", "org.eclipse.equinox.app", "org.eclipse.core.runtime", "org.eclipse.equinox.security"}) {
            File[] found = new File(plugins).listFiles((d, f) -> f.startsWith(name + "_"));
            if (found != null && found.length > 0) {
                bundles.put(name, context.installBundle(found[0].toURI().toString()));
            }
        }
        for (Bundle bundle : bundles.values()) {
            if (bundle.getHeaders().get("Fragment-Host") == null) {
                bundle.start();
            }
        }
        Bundle security = bundles.get("org.eclipse.equinox.security");
        Class<?> factory = security.loadClass("org.eclipse.equinox.security.storage.SecurePreferencesFactory");
        Object root = factory.getMethod("open", URL.class, Map.class).invoke(null, file.toURI().toURL(), Map.of(
            "org.eclipse.equinox.security.storage.defaultPassword",
            new PBEKeySpec("bobr-test-master-password".toCharArray())));
        Class<?> preferences = security.loadClass("org.eclipse.equinox.security.storage.ISecurePreferences");
        var node = preferences.getMethod("node", String.class);
        var put = preferences.getMethod("put", String.class, String.class, boolean.class);
        // Where SecurePreferencesSecretController keeps a global network profile.
        Object profiles = node.invoke(root, "dbeaver/global/network-profile");
        put.invoke(profiles, "jump", "{\"profile-id\":\"jump\",\"profile-name\":\"Jump\",\"handlers\":[{\"id\":\"ssh_tunnel\","
            + "\"user\":\"ssh-user\",\"password\":\"test-ssh-пароль-😀\",\"properties\":{\"keyPassphrase\":\"test-phrase\"}}]}", true);
        Object values = node.invoke(root, "dbeaver/values");
        put.invoke(values, "empty", "", true);
        put.invoke(values, "plain", "not-encrypted", false);
        put.invoke(values, "ключ=и пробел", "test-secret", true);
        preferences.getMethod("flush").invoke(root);
        framework.stop();
        framework.waitForStop(10000);
    }
}
