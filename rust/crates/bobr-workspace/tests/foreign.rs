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

//! Made-up files of the other programs, and what the importers of DBeaver read from such files.

use std::path::{Path, PathBuf};

use bobr_workspace::foreign::{Found, Left, Source, default_path, read, read_pasted};

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("bobr-foreign-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, text).unwrap();
        path
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn password(found: &Found) -> Option<&str> {
    found.password.as_ref().map(|secret| secret.expose())
}

fn address(found: &Found) -> (&str, &str, &str, &str) {
    (&found.host, &found.port, &found.database, &found.user)
}

#[test]
fn pgadmin() {
    let dir = Dir::new("pgadmin");
    let file = dir.file(
        "servers.json",
        r#"{"Servers": {
            "2": {"Name": "Second", "Host": "b.example", "Port": 5433, "Username": "ann",
                  "MaintenanceDB": "app",
                  "ConnectionParameters": {"sslmode": "require", "connect_timeout": 10,
                                           "sslrootcert": "<STORAGE_DIR>/ca.pem"}},
            "1": {"Name": "First", "host": "a.example", "Port": 5432},
            "3": {"Name": "No host"}}}"#,
    );
    let found = read(Source::PgAdmin, &file, Path::new("/home/u"), "").unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(address(&found[0]), ("a.example", "5432", "", ""));
    assert_eq!(address(&found[1]), ("b.example", "5433", "app", "ann"));
    let properties = &found[1].properties;
    assert_eq!(properties["connectTimeout"], "10");
    assert_eq!(properties["sslrootcert"], "/home/u/ca.pem");
}

#[test]
fn navicat() {
    let dir = Dir::new("navicat");
    // ciphered by `NavicatEncrypt.encrypt` of DBeaver, which ciphers as Navicat does
    let file = dir.file(
        "a.ncx",
        r#"<Connections>
          <Connection ConnectionName="Short" ConnType="POSTGRESQL" Host="h" Port="5432"
             Database="d" UserName="u" Password="45552D"/>
          <Connection ConnectionName="Block" ConnType="POSTGRESQL" Password="143B61A72529A9AE"/>
          <Connection ConnectionName="Long" ConnType="POSTGRESQL"
             Password="E9808B0B33CDBBAE6D03A355A12CFB95C4B236D9EB"/>
          <Connection ConnectionName="Other" ConnType="MYSQL" Password="not hex"/>
          <Connection ConnType="POSTGRESQL"/>
        </Connections>"#,
    );
    let found = read(Source::Navicat, &file, &dir.0, "").unwrap();
    let passwords: Vec<_> = found.iter().map(password).collect();
    let expected = [
        Some("abc"),
        Some("secret12"),
        Some("correct horse battery"),
        None,
    ];
    assert_eq!(passwords, expected);
    assert_eq!(address(&found[0]), ("h", "5432", "d", "u"));
    assert_eq!(found[3].left, Some(Left::Database));
}

#[test]
fn custom_formats_and_addresses() {
    let dir = Dir::new("custom");
    let csv = dir.file(
        "c.csv",
        "name,host,port,database,user,password,url\r\n\
         \"One, \"\"quoted\"\"\",h,5432,d,u,p w,\r\n\
         Url,,,,,,jdbc:postgresql://db.example:6000/sales?user=bo&password=s&ssl=true\r\n\
         Other,,,,,,jdbc:mysql://x/y\r\n\
         Broken,,,,,,jdbc:postgresql:sales\r\n\
         ,h,,,,,\r\n",
    );
    let found = read(Source::Csv, &csv, &dir.0, "").unwrap();
    assert_eq!(found.len(), 4);
    assert_eq!(found[0].name, "One, \"quoted\"");
    assert_eq!(password(&found[0]), Some("p w"));
    assert_eq!(address(&found[1]), ("db.example", "6000", "sales", "bo"));
    assert_eq!(password(&found[1]), Some("s"));
    assert_eq!(found[1].properties["ssl"], "true");
    assert!(!found[1].properties.contains_key("password"));
    assert_eq!(found[2].left, Some(Left::Database));
    assert_eq!(found[3].left, Some(Left::Address));

    let xml = dir.file(
        "c.xml",
        r#"<connections><connection name="X" host="h" port="1" database="d" user="u"
           password="p"/><connection host="nameless"/></connections>"#,
    );
    let found = read(Source::Xml, &xml, &dir.0, "").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(address(&found[0]), ("h", "1", "d", "u"));
}

#[test]
fn the_encoding_and_the_last_project() {
    let dir = Dir::new("encoding");
    let file = dir.0.join("c.csv");
    std::fs::write(&file, b"name,host\n\xcf\xf0\xee\xe4,h\n").unwrap();
    assert!(read(Source::Csv, &file, &dir.0, "").is_err());
    let found = read(Source::Csv, &file, &dir.0, "windows-1251").unwrap();
    assert_eq!(found[0].name, "Прод");
    assert!(read(Source::Csv, &file, &dir.0, "no such").is_err());

    let config = match cfg!(target_os = "macos") {
        true => "Library/Application Support/JetBrains",
        false => ".config/JetBrains",
    };
    assert_eq!(default_path(Source::DataGrip, &dir.0), None);
    dir.file("shop/.idea/dataSources.xml", "<project/>");
    dir.file(
        &format!("{config}/DataGrip/options/recentProjects.xml"),
        r#"<application><component><option name="lastOpenedProject" value="$USER_HOME$/shop"/>
        </component></application>"#,
    );
    assert_eq!(
        default_path(Source::DataGrip, &dir.0),
        Some(dir.0.join("shop"))
    );
}

#[test]
fn datagrip() {
    let dir = Dir::new("datagrip");
    dir.file(
        "project/.idea/dataSources.xml",
        r#"<project><component>
          <data-source name="Pg" uuid="1">
            <driver-ref>postgresql</driver-ref>
            <jdbc-url>jdbc:postgresql://pg:5432/shop</jdbc-url>
            <driver-properties><property name="ApplicationName" value="ide"/>
              <property name="com.intellij.x" value="y"/></driver-properties>
          </data-source>
          <data-source name="My" uuid="2"><jdbc-url>jdbc:mysql://my/db</jdbc-url></data-source>
        </component></project>"#,
    );
    dir.file(
        "project/.idea/dataSources.local.xml",
        r#"<project><component><data-source name="Pg" uuid="1">
            <database-info dbms="POSTGRES"/><user-name>ann</user-name>
            <ssh-properties><enabled>true</enabled><ssh-config-id>s1</ssh-config-id>
            </ssh-properties></data-source></component></project>"#,
    );
    let config = match cfg!(target_os = "macos") {
        true => "home/Library/Application Support/JetBrains",
        false => "home/.config/JetBrains",
    };
    dir.file(
        &format!("{config}/DataGrip2026.1/options/sshConfigs.xml"),
        r#"<application><component><configs>
            <sshConfig id="s1" host="jump" port="2222" username="t" keyPath="/k"/>
        </configs></component></application>"#,
    );
    let found = read(
        Source::DataGrip,
        &dir.0.join("project"),
        &dir.0.join("home"),
        "",
    )
    .unwrap();
    assert_eq!(found.len(), 2);
    assert_eq!(address(&found[0]), ("pg", "5432", "shop", "ann"));
    assert_eq!(found[0].properties.len(), 1);
    let ssh = found[0].ssh.as_ref().unwrap();
    assert_eq!((ssh.host.as_str(), ssh.port.as_str()), ("jump", "2222"));
    assert_eq!((ssh.auth, ssh.key.as_str()), ("PUBLIC_KEY", "/k"));
    assert_eq!(found[1].left, Some(Left::Database));

    let pasted = "#DataSourceSettings#\n#LocalDataSource: Pg\n\
        <data-source name=\"Pasted\" uuid=\"3\">\n<jdbc-url>jdbc:postgresql://p/q</jdbc-url>\n\
        </data-source>\n#END#";
    let found = read_pasted(pasted).unwrap();
    assert_eq!(address(&found[0]), ("p", "", "q", ""));
    assert!(read_pasted("nothing").is_err());
}

#[test]
fn squirrel() {
    let dir = Dir::new("squirrel");
    dir.file(
        "SQLDrivers.xml",
        r#"<Beans><Bean Class="net.sourceforge.squirrel_sql.fw.sql.SQLDriver">
            <identifier><string>d1</string></identifier><name>PostgreSQL</name>
            <driverClassName>org.postgresql.Driver</driverClassName>
            <url>jdbc:postgresql:&lt;database&gt;</url></Bean></Beans>"#,
    );
    let alias = |driver: &str, name: &str| {
        format!(
            "<Bean Class=\"net.sourceforge.squirrel_sql.client.gui.db.SQLAlias\">\
             <driverIdentifier><string>{driver}</string></driverIdentifier><name>{name}</name>\
             <url>jdbc:postgresql://s/db</url><userName>u</userName><password>p</password></Bean>"
        )
    };
    let aliases = format!(
        "<Beans>{}{}</Beans>",
        alias("d1", "Kept"),
        alias("d2", "No driver")
    );
    dir.file("SQLAliases23.xml", &aliases);
    let found = read(Source::Squirrel, &dir.0, &dir.0, "").unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(address(&found[0]), ("s", "", "db", "u"));
    assert_eq!(password(&found[0]), Some("p"));
}

#[test]
fn dbvisualizer() {
    let dir = Dir::new("dbvis");
    let database = |alias: &str, extra: &str| {
        format!(
            "<Database id=\"{alias}\"><Alias>{alias}</Alias><Driver>PostgreSQL</Driver>\
             <Userid>u</Userid><UrlVariables><Driver>\
             <UrlVariable UrlVariableName=\"Server\">h</UrlVariable>\
             <UrlVariable UrlVariableName=\"Port\">5432</UrlVariable>\
             <UrlVariable UrlVariableName=\"Database\">d</UrlVariable>\
             </Driver></UrlVariables>{extra}</Database>"
        )
    };
    let tunnelled = "<SshServers><SshServer id=\"9\"><Enabled>true</Enabled></SshServer>\
        </SshServers>";
    dir.file(
        "config233/dbvis.xml",
        &format!(
            "<DbVisualizer><Databases>{}{}{}</Databases></DbVisualizer>",
            database("tunnel", tunnelled),
            database("plain", ""),
            database("again", tunnelled)
        ),
    );
    dir.file(
        "config233/sshservers.xml",
        "<X><SshServers><SshServer id=\"9\"><SshHost>j</SshHost><SshPort>22</SshPort>\
         <SshUserid>t</SshUserid><AuthenticationType>PASSWORD</AuthenticationType>\
         </SshServer></SshServers></X>",
    );
    let found = read(Source::DbVisualizer, &dir.0, &dir.0, "").unwrap();
    let tunnels: Vec<bool> = found.iter().map(|f| f.ssh.is_some()).collect();
    assert_eq!(tunnels, [true, false, true]);
    assert_eq!(address(&found[1]), ("h", "5432", "d", "u"));
    assert!(read(Source::DbVisualizer, &dir.0.join("none"), &dir.0, "").is_err());
}

#[test]
fn workbench_is_only_listed() {
    let dir = Dir::new("workbench");
    let file = dir.file(
        "connections.xml",
        r#"<data><value type="list"><value><value key="name">M</value>
           <value key="parameterValues"><value key="hostName">h</value></value>
           </value></value></data>"#,
    );
    let found = read(Source::Workbench, &file, &dir.0, "").unwrap();
    assert_eq!((found[0].name.as_str(), found[0].host.as_str()), ("M", "h"));
    assert_eq!(found[0].left, Some(Left::Database));
}
