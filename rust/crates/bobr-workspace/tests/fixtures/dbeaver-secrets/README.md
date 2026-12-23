# Saved passwords of DBeaver

`credentials-config.json` and `secure_storage` are written by the real `DefaultValueEncryptor` and
Equinox secure storage (`Record.java`). Passwords and the master password are made up. Both files
differ on every run, because salt and vectors are random.

To record them again, with JDK 25, a built CE product (`$PLUGINS` is its `plugins` directory),
`$MODEL` the jar of `org.jkiss.dbeaver.model` and `$UTILS` the sources of `org.jkiss.utils`:

```sh
CP="$(ls $PLUGINS/org.eclipse.osgi_*.jar):$MODEL"
javac -encoding utf-8 -d /tmp/record -cp "$CP" -sourcepath "$UTILS" Record.java
java -cp "/tmp/record:$CP" Record "$PLUGINS" "$PWD"
```
