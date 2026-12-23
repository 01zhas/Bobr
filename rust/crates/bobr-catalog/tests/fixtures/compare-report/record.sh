#!/bin/sh
# Records report.txt from the real cmp.simple classes and the real XMLBuilder. The model classes
# they call (navigator nodes, property descriptors) are replaced by the small stubs below.
# Usage: record.sh <dbeaver-common checkout>
set -eu
here=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$here/../../../../../.." && pwd)
common=$(cd "$1" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
stub() { mkdir -p "$work/stub/$(dirname "$1")"; printf 'package %s;\n%s\n' "$(dirname "$1" | tr / .)" "$2" > "$work/stub/$1.java"; }
o=org/jkiss/dbeaver
m=$o/model
stub org/eclipse/core/runtime/IStatus 'public interface IStatus { boolean isOK(); String getMessage(); }'
stub $o/DBException 'public class DBException extends Exception { public DBException(String m) { super(m); } }'
stub $o/Log 'public class Log { public static Log getLog(Class<?> c) { return new Log(); } public void warn(String m, Throwable e) { throw new AssertionError(e); } }'
stub $o/utils/GeneralUtils 'public class GeneralUtils { public static final String UTF8_ENCODING = "UTF-8"; }'
stub $m/DBConstants 'public class DBConstants { public static final String PARAM_OBJECT_DEFINITION_TEXT = "objectDefinitionText"; public static final String PARAM_EXTENDED_DEFINITION_TEXT = "extendedDefinitionText"; }'
stub $m/DBPNamedObject 'public interface DBPNamedObject { String getName(); }'
stub $m/DBPDataSource 'public interface DBPDataSource {}'
stub $m/DBPDataSourceContainer 'public interface DBPDataSourceContainer extends org.jkiss.dbeaver.model.struct.DBSObject { DBPDataSource getDataSource(); }'
stub $m/DBUtils 'public class DBUtils { public static boolean isSystemObject(Object o) { return o instanceof org.jkiss.dbeaver.model.struct.DBSObject s && s.isSystem(); } }'
stub $m/struct/DBSObject 'public interface DBSObject extends org.jkiss.dbeaver.model.DBPNamedObject { default DBSObject getParentObject() { return null; } default boolean isSystem() { return false; } }'
stub $m/struct/DBSObjectContainer 'public interface DBSObjectContainer extends DBSObject { int STRUCT_ALL = 0; void cacheStructure(org.jkiss.dbeaver.model.runtime.DBRProgressMonitor m, int scope); }'
stub $m/navigator/meta/DBXTreeNode 'public record DBXTreeNode(boolean isVirtual) {}'
stub $m/navigator/DBNDatabaseNode 'import org.jkiss.dbeaver.model.runtime.*; import java.util.*;
public class DBNDatabaseNode {
    public String name, displayName, type; public boolean virtual; public DBNDatabaseNode parent; public org.jkiss.dbeaver.model.struct.DBSObject object;
    public final List<DBNDatabaseNode> children = new ArrayList<>();
    public boolean isChildOf(DBNDatabaseNode n) { for (DBNDatabaseNode p = parent; p != null; p = p.parent) if (p == n) return true; return false; }
    public String getNodeFullName() { return parent == null ? name : parent.getNodeFullName() + "/" + name; }
    public void initializeNode(Object p, DBRProgressListener l) { l.onTaskFinished(new org.eclipse.core.runtime.IStatus() { public boolean isOK() { return true; } public String getMessage() { return ""; } }); }
    public org.jkiss.dbeaver.model.struct.DBSObject getObject() { return object; }
    public String getNodeType() { return type; }
    public String getName() { return name; }
    public String getNodeDisplayName() { return displayName; }
    public org.jkiss.dbeaver.model.navigator.meta.DBXTreeNode getMeta() { return new org.jkiss.dbeaver.model.navigator.meta.DBXTreeNode(virtual); }
    public DBNDatabaseNode[] getChildren(DBRProgressMonitor m) { return children.toArray(new DBNDatabaseNode[0]); }
    public org.jkiss.dbeaver.model.DBPDataSourceContainer getDataSourceContainer() { return new org.jkiss.dbeaver.model.DBPDataSourceContainer() { public org.jkiss.dbeaver.model.DBPDataSource getDataSource() { return null; } public String getName() { return "c"; } }; }
}'
stub $m/navigator/DBNDatabaseFolder 'public class DBNDatabaseFolder extends DBNDatabaseNode {}'
stub $m/preferences/DBPPropertyDescriptor 'public interface DBPPropertyDescriptor {}'
stub $m/preferences/DBPSettingsSection 'public interface DBPSettingsSection { String get(String k); boolean getBoolean(String k); void put(String k, String v); void put(String k, boolean v); }'
stub $m/runtime/DBRProgressMonitor 'public interface DBRProgressMonitor { default void subTask(String n) {} default void worked(int w) {} default boolean isCanceled() { return false; } }'
stub $m/runtime/SubTaskProgressMonitor 'public class SubTaskProgressMonitor implements DBRProgressMonitor { public SubTaskProgressMonitor(DBRProgressMonitor m) {} }'
stub $m/runtime/DBRProgressListener 'public interface DBRProgressListener { void onTaskFinished(org.eclipse.core.runtime.IStatus s); }'
r=$o/runtime/properties
stub $r/ILazyPropertyLoadListener 'public interface ILazyPropertyLoadListener { void handlePropertyLoad(Object o, org.jkiss.dbeaver.model.preferences.DBPPropertyDescriptor p, Object v, boolean done); }'
stub $r/PropertiesContributor 'public class PropertiesContributor { public static PropertiesContributor getInstance() { return new PropertiesContributor(); } public void addLazyListener(ILazyPropertyLoadListener l) {} public void removeLazyListener(ILazyPropertyLoadListener l) {} }'
stub $r/DataSourcePropertyFilter 'public class DataSourcePropertyFilter { public DataSourcePropertyFilter(org.jkiss.dbeaver.model.DBPDataSource d) {} }'
stub $r/ObjectPropertyDescriptor 'import java.util.*;
public class ObjectPropertyDescriptor implements org.jkiss.dbeaver.model.preferences.DBPPropertyDescriptor {
    public interface Described { List<ObjectPropertyDescriptor> properties(); Object value(String id); }
    private final String id, title; private final boolean lazy, hidden;
    public ObjectPropertyDescriptor(String id, String title, boolean lazy, boolean hidden) { this.id = id; this.title = title; this.lazy = lazy; this.hidden = hidden; }
    public String getId() { return id; } public String getDisplayName() { return title; } public boolean isLazy() { return lazy; } public boolean isHidden() { return hidden; }
    public static Object getObjectClass(Object o) { return o; }
    public static List<ObjectPropertyDescriptor> extractAnnotations(Object a, Object o, DataSourcePropertyFilter f, Object b) { return ((Described) o).properties(); }
}'
stub $r/PropertyCollector 'public class PropertyCollector { public PropertyCollector(Object o, boolean lazy) {}
    public Object getPropertyValue(org.jkiss.dbeaver.model.runtime.DBRProgressMonitor m, Object o, ObjectPropertyDescriptor p, boolean f) { return ((ObjectPropertyDescriptor.Described) o).value(p.getId()); } }'
stub $o/tools/compare/simple/messages/CompareMessages 'public class CompareMessages { public static String open_in_browser = "browser", save_to_file = "file"; }'
utils=$common/modules/org.jkiss.utils/src/main/java
# Nothing in the stubs takes the place of a class under test.
javac -encoding utf-8 -d "$work/classes" -sourcepath "$work/stub:$utils" \
    "$repo"/plugins/org.jkiss.dbeaver.cmp.simple/src/org/jkiss/dbeaver/tools/compare/simple/Compare*.java \
    "$here/Record.java"
java -cp "$work/classes" Record > "$here/report.txt"
