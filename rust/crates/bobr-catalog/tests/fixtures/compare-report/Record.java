import java.io.ByteArrayOutputStream;
import java.nio.charset.StandardCharsets;
import java.util.*;

import org.jkiss.dbeaver.model.navigator.DBNDatabaseFolder;
import org.jkiss.dbeaver.model.navigator.DBNDatabaseNode;
import org.jkiss.dbeaver.model.runtime.DBRProgressMonitor;
import org.jkiss.dbeaver.model.struct.DBSObject;
import org.jkiss.dbeaver.runtime.properties.ObjectPropertyDescriptor;
import org.jkiss.dbeaver.tools.compare.simple.*;

/**
 * Writes random object trees and the report which DBeaver makes of them. The lines of a case:
 * "case onlyStructure scripts lazy onlyDifferences skipSystem", one "node" line per object in
 * depth-first order, then "report length" and the report itself.
 */
public class Record {
    static final String[] NAMES = {"a", "b", "c", "Ab", "x<y", "q\"'&>"};
    static final String[] VALUES = {null, "", "1", "2", "int4", "a<b>&\"'", "two\nlines", "tab\there", "é 😀"};
    // id, title, lazy, hidden
    static final Object[][] PROPERTIES = {
        {"name", "Name", false, false},
        {"comment", "Comment & note", false, false},
        {"oid", "OID", false, true},
        {"objectDefinitionText", "DDL", true, true},
        {"extendedDefinitionText", "Extended DDL", false, false},
        {"rows", "Rows", true, false},
    };

    // The shape of a tree and its values; equal shapes give folders which all sides have
    static Random shape;
    static Random random;

    static final class Item implements DBSObject, ObjectPropertyDescriptor.Described {
        final String name;
        final boolean system;
        final List<ObjectPropertyDescriptor> properties;
        final Map<String, String> values = new HashMap<>();

        Item(String name, boolean system, List<ObjectPropertyDescriptor> properties) {
            this.name = name;
            this.system = system;
            this.properties = properties;
        }

        public String getName() { return name; }
        public boolean isSystem() { return system; }
        public List<ObjectPropertyDescriptor> properties() { return properties; }
        public Object value(String id) { return values.get(id); }
    }

    static DBNDatabaseNode node(int depth, DBNDatabaseNode parent, String name, List<List<ObjectPropertyDescriptor>> schema) {
        boolean folder = depth > 0 && shape.nextInt(4) == 0;
        DBNDatabaseNode node = folder ? new DBNDatabaseFolder() : new DBNDatabaseNode();
        node.parent = parent;
        node.name = name;
        node.displayName = shape.nextInt(8) == 0 ? name + "!" : name;
        node.type = folder ? "Folder" : "Type " + depth;
        node.virtual = depth > 0 && shape.nextInt(10) == 0;
        Item item = new Item(name, depth > 0 && shape.nextInt(8) == 0, schema.get(depth));
        for (ObjectPropertyDescriptor property : item.properties) {
            // Mostly the same value on every side, so that equal rows occur too
            String value = random.nextInt(3) == 0 ? VALUES[random.nextInt(VALUES.length)] : "same " + property.getId();
            item.values.put(property.getId(), value);
        }
        node.object = item;
        if (depth < 2) {
            List<String> names = new ArrayList<>(List.of(NAMES));
            Collections.shuffle(names, shape);
            for (int i = shape.nextInt(4); i > 0; i--) {
                node.children.add(node(depth + 1, node, names.get(i), schema));
            }
        }
        return node;
    }

    static void print(int depth, DBNDatabaseNode node) {
        Item item = (Item) node.object;
        StringBuilder line = new StringBuilder("node\t" + depth + "\t" + (node instanceof DBNDatabaseFolder ? 1 : 0)
            + "\t" + (node.virtual ? 1 : 0) + "\t" + (item.system ? 1 : 0)
            + "\t" + escape(node.name) + "\t" + escape(node.displayName) + "\t" + node.type);
        for (ObjectPropertyDescriptor p : item.properties) {
            Object value = item.value(p.getId());
            line.append('\t').append(p.getId()).append('\t').append(p.getDisplayName()).append('\t')
                .append(p.isLazy() ? 1 : 0).append('\t').append(p.isHidden() ? 1 : 0).append('\t')
                .append(value == null ? "\\0" : escape(value.toString()));
        }
        System.out.println(line);
        for (DBNDatabaseNode child : node.children) {
            print(depth + 1, child);
        }
    }

    static String escape(String text) {
        return text.replace("\\", "\\\\").replace("\t", "\\t").replace("\n", "\\n");
    }

    public static void main(String[] args) throws Exception {
        System.setOut(new java.io.PrintStream(System.out, true, StandardCharsets.UTF_8));
        DBRProgressMonitor monitor = new DBRProgressMonitor() {};
        for (int seed = 0; seed < 64; seed++) {
            random = new Random(seed);
            List<List<ObjectPropertyDescriptor>> schema = new ArrayList<>();
            for (int depth = 0; depth < 3; depth++) {
                List<ObjectPropertyDescriptor> properties = new ArrayList<>();
                for (Object[] p : PROPERTIES) {
                    if (random.nextInt(3) != 0) {
                        properties.add(new ObjectPropertyDescriptor((String) p[0], (String) p[1], (Boolean) p[2], (Boolean) p[3]));
                    }
                }
                schema.add(properties);
            }
            List<DBNDatabaseNode> roots = new ArrayList<>();
            for (int i = 2 + seed % 2; i > 0; i--) {
                shape = new Random(seed % 4 < 2 ? seed * 31L : seed * 31L + i);
                roots.add(node(0, null, "root" + i, schema));
            }
            CompareObjectsSettings settings = new CompareObjectsSettings(roots);
            settings.setCompareOnlyStructure((seed & 4) != 0);
            settings.setCompareScripts((seed & 8) != 0);
            settings.setCompareLazyProperties((seed & 16) != 0);
            settings.setShowOnlyDifferences((seed & 32) != 0);
            settings.setSkipSystemObjects(random.nextBoolean());

            CompareObjectsExecutor executor = new CompareObjectsExecutor(settings);
            CompareReport report = executor.compareObjects(monitor, roots);
            executor.dispose();
            ByteArrayOutputStream out = new ByteArrayOutputStream();
            new CompareReportRenderer().renderReport(monitor, report, settings, out);

            System.out.println("case\t" + settings.isCompareOnlyStructure() + "\t" + settings.isCompareScripts() + "\t"
                + settings.isCompareLazyProperties() + "\t" + settings.isShowOnlyDifferences() + "\t" + settings.isSkipSystemObjects());
            for (DBNDatabaseNode root : roots) {
                print(0, root);
            }
            byte[] bytes = out.toByteArray();
            System.out.println("report\t" + bytes.length);
            System.out.write(bytes);
            System.out.println();
            System.out.flush();
        }
    }
}
