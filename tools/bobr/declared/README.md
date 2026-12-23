# Что DBeaver описывает данными

`extract.py` читает `plugin.xml` и `.properties` и печатает JSON: драйверы, команды с клавишами, страницы настроек и строки en/ru. Зависимостей нет, только Python 3.

```sh
python3 -I tools/bobr/declared/extract.py drivers      # также commands, pages, strings
python3 -I tools/bobr/declared/extract.py ru "Disconnect"  # как это переведено в DBeaver
python3 -I tools/bobr/declared/extract.py write        # обновить rust/crates/bobr-providers/drivers.json
python3 -I tools/bobr/declared/extract.py check        # файл не отстал от plugin.xml
```

Встроенный драйвер PostgreSQL нового клиента берётся из `drivers.json`, а не переписан руками.
