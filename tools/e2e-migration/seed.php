<?php
// Puts into a fresh Pterodactyl panel what tools/e2e-migration.sh copies, with the panel's own
// services. Run inside its container: php seed.php <nodes|servers|suspend> <input.json>.

require '/app/vendor/autoload.php';
$app = require '/app/bootstrap/app.php';
$app->make(Illuminate\Contracts\Console\Kernel::class)->bootstrap();

use Illuminate\Http\UploadedFile;
use Pterodactyl\Models;
use Pterodactyl\Services;

[, $what, $file] = $argv;
$in = json_decode(file_get_contents($file), true, 512, JSON_THROW_ON_ERROR);
$make = fn (string $class) => $app->make($class);

if ($what === 'nodes') {
    $users = [];
    foreach ($in['users'] as $key => $user) {
        $users[$key] = $make(Services\Users\UserCreationService::class)->handle($user + [
            'name_first' => 'E2E', 'name_last' => $key, 'root_admin' => $key === 'admin',
        ]);
    }
    $token = $users['admin']->createToken('kurogane', []);
    $location = Models\Location::query()->forceCreate(['short' => 'kg', 'long' => 'kg']);
    $node = $make(Services\Nodes\NodeCreationService::class)->handle([
        'public' => true, 'name' => 'kg-ptero-node', 'location_id' => $location->id,
        'fqdn' => $in['wings_ip'], 'scheme' => 'http', 'behind_proxy' => false, 'maintenance_mode' => false,
        'memory' => 65536, 'memory_overallocate' => 0, 'disk' => 200000, 'disk_overallocate' => 0,
        'upload_size' => 100, 'daemonListen' => 8080, 'daemonSFTP' => 2022, 'daemonBase' => $in['volumes'],
    ]);
    foreach ($in['ports'] as $port => $note) {
        Models\Allocation::query()->forceCreate([
            'node_id' => $node->id, 'ip' => '127.0.0.1', 'port' => $port, 'notes' => $note ?: null,
        ]);
    }
    echo json_encode([
        'key' => $token->accessToken->identifier . $token->plainTextToken,
        'key_identifier' => $token->accessToken->identifier,
        'wings' => $node->refresh()->getConfiguration(),
    ]), "\n";
} elseif ($what === 'servers') {
    $egg = $make(Services\Eggs\Sharing\EggImporterService::class)->handle(
        new UploadedFile($in['egg_file'], 'egg.json', 'application/json', null, true),
        Models\Nest::query()->orderBy('id')->firstOrFail()->id,
    );
    $made = [];
    foreach ($in['servers'] as $key => $wanted) {
        $of = $wanted['egg'] === 'own' ? $egg : Models\Egg::query()->where('name', $wanted['egg'])->firstOrFail();
        $environment = [];
        foreach ($of->variables as $variable) {
            $environment[$variable->env_variable] = $wanted['environment'][$variable->env_variable] ?? $variable->default_value;
        }
        $ids = array_map(
            fn ($port) => Models\Allocation::query()->where('port', $port)->firstOrFail()->id,
            $wanted['ports'],
        );
        $server = $make(Services\Servers\ServerCreationService::class)->handle([
            'name' => $wanted['name'],
            'owner_id' => Models\User::query()->where('email', $wanted['owner'])->firstOrFail()->id,
            'egg_id' => $of->id,
            'image' => $wanted['image'],
            'startup' => $wanted['startup'] ?? $of->startup,
            'environment' => $environment,
            'memory' => $wanted['memory'], 'swap' => 0, 'io' => 500,
            'cpu' => $wanted['cpu'], 'disk' => $wanted['disk'],
            'allocation_id' => $ids[0], 'allocation_additional' => array_slice($ids, 1),
            'database_limit' => $wanted['limits']['databases'],
            'allocation_limit' => $wanted['limits']['allocations'],
            'backup_limit' => $wanted['limits']['backups'],
            'skip_scripts' => true,
        ]);
        foreach ($wanted['subusers'] ?? [] as $email => $permissions) {
            $make(Services\Subusers\SubuserCreationService::class)->handle($server, $email, $permissions);
        }
        foreach ($wanted['schedules'] ?? [] as $schedule) {
            $row = Models\Schedule::query()->forceCreate([
                'server_id' => $server->id, 'is_active' => true, 'is_processing' => false,
                'next_run_at' => Carbon\CarbonImmutable::now()->addYear(),
            ] + array_diff_key($schedule, ['tasks' => 1]));
            foreach ($schedule['tasks'] as $n => $task) {
                Models\Task::query()->forceCreate(['schedule_id' => $row->id, 'sequence_id' => $n + 1] + $task);
            }
        }
        $made[$key] = $server->uuid;
    }
    echo json_encode($made), "\n";
} elseif ($what === 'suspend') {
    $server = Models\Server::query()->where('uuid', $in['uuid'])->firstOrFail();
    $make(Services\Servers\SuspensionService::class)->toggle($server, 'suspend');
}
